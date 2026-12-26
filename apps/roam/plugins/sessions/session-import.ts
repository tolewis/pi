// `SessionImport`: a session file of the Pi terminal agent (`~/.pi/agent/sessions/**/*.jsonl`) brought whole into a
// conversation that has no entries yet: its messages with their thinking, tool calls, tool results, images and times,
// and its compactions. The file's active branch is taken (from its last entry up to the root); other branches stay in
// the file. Only a `.jsonl` under this server's own `~/.pi/agent/sessions` is read.

import { readFile, realpath } from "node:fs/promises";
import { homedir } from "node:os";
import type { EntryDraft, EntryId } from "@earendil-works/pi-durable";
import { type FacetHost, invalid, type PiRoamPrincipal, until } from "@earendil-works/pi-roam/v1";
import { conversationId } from "@earendil-works/pi-roam/v1/harness";
import { admitBySessionAccess } from "@earendil-works/pi-roam/v1/worker";
import { SessionHarness } from "@earendil-works/pi-roam/v1/worker/harness";
import { SessionImport } from "./contract.ts";

/** Durable's entry kinds, by name: a worker facet takes no value from Durable itself. */
const USER = "pi.user";
const ASSISTANT = "pi.assistant";
const TOOL_RESULT = "pi.tool-result";
const COMPACTION = "pi.compaction";

/** A line of a session file, as far as this reads it. */
interface Line {
	readonly type?: string;
	readonly id?: string;
	readonly parentId?: string | null;
	readonly timestamp?: string;
	readonly message?: Record<string, unknown> & { readonly role?: string };
	readonly summary?: string;
	readonly firstKeptEntryId?: string;
	readonly content?: unknown;
}

/** One entry to append, and the file's id it stands for. */
export interface Planned {
	readonly from: string;
	readonly draft: Omit<EntryDraft, "head">;
	/** A compaction: the file's id of the first entry it keeps. */
	readonly keeps?: string;
}

/** The entries of the active branch of the session file `text`, oldest first, and how many lines are of other branches. */
export function planImport(text: string): { planned: Planned[]; otherBranches: number } {
	const lines: Line[] = [];
	for (const raw of text.split("\n")) {
		if (raw.trim() === "") continue;
		try {
			lines.push(JSON.parse(raw) as Line);
		} catch {
			// As pi reads it: a broken line is left out.
		}
	}
	if (lines[0]?.type !== "session") throw invalid("args", "sessions: not a pi session file");
	const byId = new Map(lines.slice(1).flatMap((line) => (line.id === undefined ? [] : [[line.id, line] as const])));
	const branch: Line[] = [];
	for (let line = lines.length > 1 ? lines.at(-1) : undefined; line !== undefined; ) {
		branch.push(line);
		const parent = line.parentId;
		line = parent === null || parent === undefined ? undefined : byId.get(parent);
		if (branch.length > byId.size) throw invalid("args", "sessions: the file's entries go in a circle");
	}
	branch.reverse();
	const planned: Planned[] = [];
	for (const line of branch) {
		const next = plan(line);
		if (next !== undefined) planned.push({ from: line.id ?? "", ...next });
	}
	return { planned, otherBranches: byId.size - branch.length };
}

/** What `line` becomes: `undefined` for what only the terminal reads (a model change, a label). */
function plan(line: Line): Omit<Planned, "from"> | undefined {
	const at = Date.parse(line.timestamp ?? "") || 0;
	// Cast: the file's messages are pi-ai's own, written by pi.
	const user = (content: unknown) =>
		({ kind: USER, model: [{ role: "user", content, timestamp: at }] }) as unknown as EntryDraft;
	if (line.type === "compaction") {
		const summary = `The conversation history before this point was compacted into the following summary:\n\n<summary>\n${line.summary ?? ""}\n</summary>`;
		const draft = user([{ type: "text", text: summary }]);
		return {
			draft: { ...draft, kind: COMPACTION, data: { reason: "manual" } },
			keeps: line.firstKeptEntryId,
		};
	}
	if (line.type === "branch_summary") return { draft: user([{ type: "text", text: line.summary ?? "" }]) };
	if (line.type === "custom_message") return { draft: user(line.content) };
	const message = line.message;
	if (line.type !== "message" || message === undefined) return undefined;
	const model = [message] as unknown as EntryDraft["model"];
	switch (message.role) {
		case "user":
			return { draft: { kind: USER, model } };
		case "assistant":
			return { draft: { kind: ASSISTANT, model } };
		case "toolResult":
			return { draft: { kind: TOOL_RESULT, model, data: { diagnostics: [] } } };
		case "custom":
			return { draft: user(message.content) };
		case "bashExecution": {
			// A command the person ran in the terminal, as the model was told of it.
			const said = `Ran \`${String(message.command)}\`\n\`\`\`\n${String(message.output)}\n\`\`\``;
			return { draft: user([{ type: "text", text: said }]) };
		}
		default:
			return undefined;
	}
}

/** The text of the session file at `path`, which is a `.jsonl` under `~/.pi/agent/sessions`. */
async function readSession(path: string): Promise<string> {
	const refused = () => invalid("args", "sessions: only a .jsonl file under ~/.pi/agent/sessions can be imported");
	// machine-paths: a file of this server's own disk, checked to lie under pi's session folder; never stored.
	const root = await realpath(`${homedir()}/.pi/agent/sessions`).catch(() => {
		throw refused();
	});
	const file = await realpath(path).catch(() => {
		throw invalid("args", "sessions: no such file");
	});
	// machine-paths: as above, both are real paths of this machine.
	if (!file.startsWith(`${root}/`) || !file.endsWith(".jsonl")) throw refused();
	return await readFile(file, "utf8");
}

export function serveSessionImport(host: FacetHost<PiRoamPrincipal>): void {
	host.serve(
		SessionImport,
		({ conversation }, _principal, _admitted, self) => {
			const harness = self.registry(SessionHarness);
			const id = conversationId(conversation);
			return {
				run: async ({ path }, ctx) => {
					const { planned, otherBranches } = planImport(await readSession(path));
					const value = (await until(harness, (found) => found !== undefined, ctx))!;
					const found = await value.durable.conversation(id, ctx);
					if (found === undefined) throw invalid("args", `sessions: no conversation ${conversation} here`);
					await value.ready(ctx);
					await found.commit(async (tx) => {
						const made = new Map<string, EntryId>();
						for (const { from, draft, keeps } of planned) {
							const head = keeps === undefined ? undefined : made.get(keeps);
							const entry = await tx.appendEntry(found.id, head === undefined ? draft : { ...draft, head });
							made.set(from, entry.id);
						}
					}, ctx);
					return { entries: planned.length, otherBranches };
				},
			};
		},
		{ admit: admitBySessionAccess(SessionImport) },
	);
}
