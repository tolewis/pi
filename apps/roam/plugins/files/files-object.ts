// `Files { workspace, machine }` on the server: admitted for a person with Use or Read on the machine at the place,
// live, with their reach (`files-admission.ts`). Each call reaches the machine anew and takes every path through
// `reachablePath`: anywhere for Use, only the place's folders and its uploads folder for Read, which uploads nothing but
// a message's attachments and makes no folder. The machine's daemon search is kept per object, which lingers a minute
// so typing pauses and a closed list keep it. A download's, a page's or an upload's address is signed in for its file
// only.

import { createHash } from "node:crypto";
import {
	BACKGROUND_CONTEXT,
	type Context,
	type Ctx,
	constant,
	type EpochMs,
	type FacetHost,
	type FollowAttachment,
	type FollowObserver,
	forbidden,
	invalid,
	isChordError,
	type PiRoamPrincipal,
	parentPath,
	pathParts,
	type Reference,
	reportError,
	uuidv7,
	type WorkspaceId,
} from "@earendil-works/pi-roam/v1";
import { placedFolder, Things } from "@earendil-works/pi-roam/v1/server";
import { MachineConnections, type MachineHost, scratchRootOf } from "@earendil-works/pi-roam/v1/server/environments";
import { SignIns } from "@earendil-works/pi-roam/v1/server/sign-in";
import { AttachSlots } from "./attach-slots.ts";
import { attachTarget, uploadsFolderOn } from "./attachments.ts";
import { completeIn } from "./complete.ts";
import { foldersNow, PlaceFoldersOf, reachablePath } from "./contract.server.ts";
import {
	type DownloadLasts,
	FILES_TEXT_MAX,
	type FileContent,
	type FileEntry,
	type FileSaveResult,
	Files,
	type FilesReach,
	type FoundEntry,
	type HomeRead,
	type NearestFolder,
} from "./contract.ts";
import { FileIndex } from "./file-index.ts";
import { isPage } from "./file-type.ts";
import { admitFiles } from "./files-admission.ts";
import { serveFolderListing } from "./folder-listing.ts";
import { messages } from "./messages.ts";
import { downloadPath, pagePath, SLOT_PARAM, uploadPath } from "./own.ts";
import { failureOf, joined, must, nearestEntry, placedFolderOn, reached, refusalOf } from "./places.ts";
import { searchFiles } from "./search.ts";

/** How long a `Files` object outlives its last holder: its search kept over typing pauses and a closed `@` list. */
const LINGER_MS = 60_000;

/** Serves `Files` on `host`: for a person with Use or Read on the machine in the workspace. */
export function serveFiles(host: FacetHost<PiRoamPrincipal>): void {
	host.serve(
		Files,
		({ workspace, machine }, _principal, { access }, self) => {
			const things = self.get(Things, {});
			const keep = self.registry(MachineConnections);
			const signIns = self.get(SignIns, {});
			const slots = self.get(AttachSlots, {});
			const reach = (ctx: Context) => reached(things, keep.value, workspace, machine, ctx);
			// Read's folders: the place's, read at each use (Use reads none).
			const place = access === "read" ? self.get(PlaceFoldersOf, { workspace, machine }) : undefined;
			/** Full path `path` on `at`, links resolved, refused for Read outside the place's folders as they are now. */
			const placed = async (at: MachineHost, path: string, ctx: Context) =>
				reachablePath(
					at,
					place === undefined ? USE_REACH : { kind: "read", folders: await foldersNow(place, ctx) },
					workspace,
					path,
					ctx,
				);
			const index = self.open(
				async () => new FileIndex(),
				(opened) => opened.close(),
			);
			// A Retry of the home's read: a new read.
			const asked = self.writable(0);
			return {
				home: self.follow(asked, async (_asked, _observer, ctx) => ({
					value: await homeOf(reach, ctx),
					detach: () => {},
				})),
				access:
					place === undefined
						? constant(USE)
						: self.follow((observer, ctx) => readAccess(place, () => reach(ctx), workspace, observer, ctx)),
				refresh: async () => {
					asked.set(asked.value + 1);
					return null;
				},
				folder: async ({ path }, ctx) => {
					const at = await reach(ctx);
					return placedFolderOn(at, await placed(at, path, ctx), ctx);
				},
				makeFolder: async ({ path }, ctx) => {
					if (place !== undefined) throw makeNeedsUse();
					const at = fullOn(await reach(ctx), path);
					// Use reaches every path, so the folder is made where it is typed; a recursive make keeps one there.
					must(await at.env.createDir(path, { recursive: true }, ctx));
					return placedFolderOn(at, await placed(at, path, ctx), ctx);
				},
				nearestFolder: async ({ path }, ctx) => {
					if (place !== undefined) throw makeNeedsUse();
					return nearestFolderOn(fullOn(await reach(ctx), path), path, ctx);
				},
				info: async ({ path }, ctx) => {
					const at = await reach(ctx);
					return entryOf(must(await at.env.fileInfo(await placed(at, path, ctx), ctx)));
				},
				search: async ({ folder, query, only }, ctx) => {
					const at = await reach(ctx);
					const where = await placed(at, folder, ctx);
					return (
						(await index.value.search(at, where, query, ctx, only)) ?? searchFiles(at, where, query, ctx, only)
					);
				},
				complete: async ({ folder, prefix }, ctx) => {
					const at = await reach(ctx);
					// The folder as the machine spells it comes back with the entries: the `@` chips' paths are built from it.
					const placedFolder = await placedFolderOn(at, await placed(at, folder, ctx), ctx);
					return { folder: placedFolder, ...(await completeIn(at, placedFolder, prefix, ctx)) };
				},
				read: async ({ path }, ctx) => {
					const at = await reach(ctx);
					return content(at, await placed(at, path, ctx), ctx);
				},
				save: async ({ path, text, expectedVersion }, ctx) => {
					if (place !== undefined) throw saveNeedsUse();
					const at = await reach(ctx);
					const bytes = UTF8_ENCODE.encode(text);
					if (bytes.byteLength > FILES_TEXT_MAX) throw saveTooLarge();
					let target: string;
					try {
						target = await placed(at, path, ctx);
					} catch (error) {
						const isNotFound =
							isChordError(error) &&
							error.code === "invalid" &&
							(error.details as { message?: { key?: string } } | undefined)?.message?.key === "notFound";
						if (isNotFound) {
							if (expectedVersion !== undefined) return { kind: "conflict" };
							const folder = parentPath(path);
							if (folder === undefined) throw error;
							const placedDir = await placed(at, folder, ctx);
							const name = path.slice(folder.length).replace(/^[/\\]+/, "");
							if (name === "" || name.includes("/") || name.includes("\\")) throw error;
							target = joined(placedDir, name);
						} else {
							throw error;
						}
					}
					return saveContent(at, target, bytes, expectedVersion, ctx);
				},
				download: async ({ path, lasts }, ctx) => {
					const at = await reach(ctx);
					const file = must(await at.env.fileInfo(await placed(at, path, ctx), ctx));
					if (file.kind !== "file") throw notFile(file.path);
					// The calling sign-in, not the object's principal: one object serves every sign-in of the person.
					return {
						url: await signedUrl(signIns, ctx.principal, downloadPath(workspace, machine, file.path), ctx, lasts),
					};
				},
				page: async ({ path }, ctx) => {
					const at = await reach(ctx);
					const file = must(await at.env.fileInfo(await placed(at, path, ctx), ctx));
					if (file.kind !== "file") throw notFile(file.path);
					if (!isPage(file.name)) throw notPage(file.path);
					return {
						url: await signedUrl(signIns, ctx.principal, pagePath(workspace, machine, file.path), ctx, "hour"),
					};
				},
				entry: async ({ folder, name }, ctx) => {
					const at = await reach(ctx);
					const found = await at.env.fileInfo(joined(await placed(at, folder, ctx), name), ctx);
					if (found.ok) return { kind: "present", entry: entryOf(found.value) };
					// Only the machine's not-found is an absence: any other failure is the caller's to see.
					if (found.error.code !== "not_found") must(found);
					return ABSENT;
				},
				upload: async ({ folder, name }, ctx) => {
					if (place !== undefined) throw viewOnly();
					const at = await reach(ctx);
					const path = joined(await placed(at, folder, ctx), name);
					return { url: await signedUrl(signIns, ctx.principal, uploadPath(workspace, machine, path), ctx) };
				},
				attach: async ({ name }, ctx) => {
					const at = await reach(ctx);
					const { path } = await attachTarget(at, workspace, name, ctx);
					const url = await signedUrl(signIns, ctx.principal, uploadPath(workspace, machine, path), ctx);
					// Read lands only at this address (the upload route takes its slot by the secret it carries).
					if (place === undefined || ctx.principal?.kind !== "person") return { url, path };
					const secret = await slots.issue({ machine, path, person: ctx.principal.person }, ctx);
					return { url: `${url}&${SLOT_PARAM}=${secret}`, path };
				},
			};
		},
		{ admit: admitFiles, linger: LINGER_MS },
	);
	serveFolderListing(host, admitFiles);
}

/**
 * Attaches `observer` to what a person with Read reaches, as `Files.access` shows it: the place's folders, followed
 * (`place`), then the place's uploads folder, read on the machine (`at`) once; the folders alone when it can't be
 * reached.
 */
async function readAccess(
	place: Reference<typeof PlaceFoldersOf>,
	at: () => Promise<MachineHost>,
	workspace: WorkspaceId,
	observer: FollowObserver<unknown>,
	context: Context,
): Promise<FollowAttachment<FilesReach>> {
	let uploads: string[] = [];
	try {
		uploads = [await uploadsFolderOn(await at(), workspace, context)];
	} catch {
		context.abortSignal?.throwIfAborted();
	}
	const watch = await place.folders.watch(context);
	const accessOf = (folders: readonly string[]): FilesReach => ({ kind: "read", folders: [...folders, ...uploads] });
	watch.start(async (call, callContext) => {
		if (call.kind !== "value") return observer.advance(call, callContext);
		const value = accessOf(call.value);
		observer.advance({ kind: "value", value, ops: [["r", value]], retired: false }, callContext);
	});
	return { value: accessOf(watch.value), detach: () => void watch.stop() };
}

/**
 * `at`, once `path` is full by its own system: another system's spelling (`C:\work` on a POSIX machine) would read as a
 * name relative to wherever its connection works, and a folder made there.
 */
function fullOn(at: MachineHost, path: string): MachineHost {
	if (pathParts(path)?.rules.system === at.platform) return at;
	throw invalid("args", `files: ${path} is no full path on this machine`, {
		message: messages.message("notFullPath"),
	});
}

/**
 * The names on `at` below the folder nearest full path `path` that is there, on the way to `path`, that aren't
 * (`nearestEntry`); refused where that nearest entry is no folder (a file, a link leading nowhere or to a file), so
 * nothing could be made in it.
 */
async function nearestFolderOn(at: MachineHost, path: string, context: Context): Promise<NearestFolder> {
	const nearest = await nearestEntry(at, path, context);
	if (nearest.kind === "failed") throw refusalOf(nearest.error);
	await placedFolderOn(at, nearest.path, context);
	return { missing: nearest.missing };
}

/** Use, as `Files.access` shows it and as a path is checked for it: one value. */
const USE: FilesReach = { kind: "use" };
const USE_REACH = { kind: "use" } as const;

/** The machine's home folder, as its host gives it, placed, with its scratch root; or why not. */
async function homeOf(reach: (ctx: Context) => Promise<MachineHost>, context: Context): Promise<HomeRead> {
	try {
		const at = await reach(context);
		// The machine's home as its host gives it, placed at its connect (`MachineHost.home`: This device's is the server
		// option `home`, where a session with no folder starts), so it is the keeper's home too.
		return { kind: "found", home: at.home, scratch: await scratchRootOn(at, context) };
	} catch (error) {
		context.abortSignal?.throwIfAborted();
		return failureOf(error);
	}
}

/**
 * The folder `at`'s scratch folders go in (`scratchRootOf`), placed as the keeper places each one it makes; as the host
 * gives it while none was made (nothing there to place).
 */
async function scratchRootOn(at: MachineHost, context: Context): Promise<string> {
	const root = scratchRootOf(at);
	const placed = await placedFolder(at.env, root, context);
	return placed.ok ? placed.value : root;
}

/** An entry as a machine lists it. */
export type Listed = {
	readonly name: string;
	readonly path: string;
	readonly kind: FileEntry["kind"];
	readonly size: number;
	readonly mtimeMs: number;
};

/** `listed` as Files answers it: its time in whole milliseconds. */
export function entryOf(listed: Listed): FileEntry {
	const { name, path, kind, size } = listed;
	// A machine's time in milliseconds, made whole: a time.
	return { name, path, kind, size, modified: Math.max(0, Math.floor(listed.mtimeMs)) as EpochMs };
}

/** A name confirmed absent: one value. */
const ABSENT: FoundEntry = { kind: "absent" };

/** Decodes UTF-8 strictly while preserving any leading BOM: a file that isn't UTF-8 is downloaded. */
const UTF8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const UTF8_ENCODE = new TextEncoder();

/** SHA-256 hex version of file bytes. */
export function versionOf(bytes: Uint8Array): string {
	return createHash("sha256").update(bytes).digest("hex");
}

/** File `path`'s content: its text when it is UTF-8 without NUL of at most `FILES_TEXT_MAX` bytes, else its size. */
async function content(at: MachineHost, path: string, context: Context): Promise<FileContent> {
	const reader = must(await at.env.openBinaryReader(path, { noFollow: true }, context));
	try {
		const { size } = must(await reader.info(context));
		if (size > FILES_TEXT_MAX) return { kind: "download", size };
		const bytes = must(await reader.read(0, size, context));
		if (bytes.includes(0)) return { kind: "download", size };
		try {
			return { kind: "text", text: UTF8.decode(bytes), size, version: versionOf(bytes) };
		} catch {
			return { kind: "download", size };
		}
	} finally {
		await reader.close(context);
	}
}

/** Reads the SHA-256 hex version of `target`, or `undefined` if it does not exist. */
async function readVersion(at: MachineHost, target: string, context: Context): Promise<string | undefined> {
	const info = await at.env.fileInfo(target, context);
	if (!info.ok) {
		if (info.error.code === "not_found") return undefined;
		throw must(info);
	}
	if (info.value.kind !== "file") throw notFile(target);
	const reader = must(await at.env.openBinaryReader(target, { noFollow: true }, context));
	try {
		const { size } = must(await reader.info(context));
		return versionOf(must(await reader.read(0, size, context)));
	} finally {
		await reader.close(context);
	}
}

/**
 * Writes `bytes` to resolved file `target` whole and atomically via a temp file in the same folder.
 * - Existing file: `expectedVersion` is required and must match both before staging and directly before rename.
 *   When omitted or stale, returns `{ kind: "conflict", current }` without overwriting.
 * - New file: `expectedVersion` may be omitted only when the file does not exist; if a file appears before rename,
 *   returns `{ kind: "conflict", current }` without overwriting.
 * - Mode preservation: reads the target's mode and applies it to the empty temp file BEFORE writing `bytes`.
 */
async function saveContent(
	at: MachineHost,
	target: string,
	bytes: Uint8Array,
	expectedVersion: string | undefined,
	context: Context,
): Promise<FileSaveResult> {
	const initialVersion = await readVersion(at, target, context);
	if (initialVersion === undefined) {
		if (expectedVersion !== undefined) return { kind: "conflict" };
	} else {
		if (expectedVersion === undefined || initialVersion !== expectedVersion) {
			return { kind: "conflict", current: initialVersion };
		}
	}

	let targetMode: number | undefined;
	if (initialVersion !== undefined && at.env.fileMode !== undefined) {
		targetMode = must(await at.env.fileMode(target, context));
	}

	const folder = parentPath(target);
	if (folder === undefined) throw notFile(target);
	const temp = joined(folder, `.pi-roam-save-${uuidv7()}`);
	try {
		// Create empty temp file and apply the target's mode BEFORE writing any content.
		must(await at.env.writeFile(temp, new Uint8Array(), context));
		if (targetMode !== undefined && at.env.chmod !== undefined) {
			must(await at.env.chmod(temp, targetMode, context));
		}
		must(await at.env.writeFile(temp, bytes, context));
		must(await at.env.flushFile(temp, context));

		// Re-check version (or absence for a new file) directly before the atomic rename.
		const latestVersion = await readVersion(at, target, context);
		if (expectedVersion === undefined) {
			if (latestVersion !== undefined) {
				const removed = await at.env.remove(temp, { force: true }, BACKGROUND_CONTEXT);
				if (!removed.ok) {
					reportError(`files: a save's temp file ${temp} was not removed`, removed.error, BACKGROUND_CONTEXT);
				}
				return { kind: "conflict", current: latestVersion };
			}
		} else if (latestVersion !== expectedVersion) {
			const removed = await at.env.remove(temp, { force: true }, BACKGROUND_CONTEXT);
			if (!removed.ok) {
				reportError(`files: a save's temp file ${temp} was not removed`, removed.error, BACKGROUND_CONTEXT);
			}
			return latestVersion === undefined ? { kind: "conflict" } : { kind: "conflict", current: latestVersion };
		}

		must(await at.env.renameFile(temp, target, context));
	} catch (error) {
		const removed = await at.env.remove(temp, { force: true }, BACKGROUND_CONTEXT);
		if (!removed.ok) {
			reportError(`files: a save's temp file ${temp} was not removed`, removed.error, BACKGROUND_CONTEXT);
		}
		throw error;
	}
	const flushed = await at.env.flushDir(folder, BACKGROUND_CONTEXT);
	if (!flushed.ok) {
		reportError(`files: ${folder} was not flushed after a save landed`, flushed.error, BACKGROUND_CONTEXT);
	}
	const saved = must(await at.env.fileInfo(target, context));
	return {
		kind: "saved",
		size: bytes.byteLength,
		modified: Math.max(0, Math.floor(saved.mtimeMs)) as EpochMs,
		version: versionOf(bytes),
	};
}

/**
 * Address `path` signed in as `principal`'s sign-in, lasting as `lasts` says (`once` when left out), refused for a
 * caller signed in otherwise: a link carries no bearer token.
 */
async function signedUrl(
	signIns: Reference<typeof SignIns>,
	principal: PiRoamPrincipal | undefined,
	path: string,
	ctx: Ctx<PiRoamPrincipal>,
	lasts?: DownloadLasts,
): Promise<string> {
	if (principal?.kind !== "person" || principal.signIn === undefined) {
		throw forbidden("files: a transfer needs a sign-in", { message: messages.message("noSignIn") });
	}
	return (await signIns.urlToken({ signIn: principal.signIn, path, ...(lasts === undefined ? {} : { lasts }) }, ctx))
		.url;
}

/** The refusal of a path that is no file. */
function notFile(path: string) {
	return invalid("args", `files: ${path} is no file`, { message: messages.message("notFile") });
}

/** The refusal of an upload by a person with Read alone (an attachment lands all the same: `attach`). */
function viewOnly() {
	return forbidden("files: uploading needs Use on the machine", { message: messages.message("viewOnly") });
}

/** The refusal of a folder made by a person with Read alone. */
function makeNeedsUse() {
	return forbidden("files: making a folder needs Use on the machine", { message: messages.message("makeNeedsUse") });
}

/** The refusal of a file saved by a person with Read alone. */
function saveNeedsUse() {
	return forbidden("files: saving a file needs Use on the machine", { message: messages.message("saveNeedsUse") });
}

/** The refusal of text larger than `FILES_TEXT_MAX` passed to `Files.save`. */
function saveTooLarge() {
	return invalid("args", `files: text exceeds ${FILES_TEXT_MAX} bytes`, { message: messages.message("saveTooLarge") });
}

/** The refusal of a page that isn't HTML. */
function notPage(path: string) {
	return invalid("args", `files: ${path} is no page`, { message: messages.message("notPage") });
}
