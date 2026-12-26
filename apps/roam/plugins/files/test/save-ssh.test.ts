import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { chmod, mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { BACKGROUND_CONTEXT as context } from "@earendil-works/pi-roam/v1";
import { type E2eWorld, e2eWorld } from "../../ssh/test/e2e-world.ts";
import { SSHD_SKIP, type Sshd, startSshd } from "../../ssh/test/sshd.ts";
import { Files } from "../contract.ts";

describe("Files.save over SSH", () => {
	let sshd: Sshd;
	let w: E2eWorld;
	let dir: string;
	let box: Awaited<ReturnType<E2eWorld["make"]>>;

	before(async () => {
		if (SSHD_SKIP !== false) {
			throw new Error(`SSH test cannot run: ${SSHD_SKIP}`);
		}
		sshd = await startSshd();
		dir = await mkdtemp(join(tmpdir(), "pi-roam-files-save-ssh-"));
		w = await e2eWorld();

		const keyFile = join(dir, "id_ed25519");
		execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-f", keyFile]);
		const key = execFileSync("cat", [keyFile], { encoding: "utf8" });
		const publicKey = execFileSync("cat", [`${keyFile}.pub`], { encoding: "utf8" }).trim();
		await sshd.authorize(publicKey);

		const address = { host: "127.0.0.1", port: sshd.port, user: userInfo().username };
		const pasted = await w.drafting((draft, ctx) => draft.stageKey({ key }, ctx));
		const signIn = { kind: "pasted" as const, handle: pasted.handle };
		const first = await w.test({ address, hostKeys: [], signIn });
		const hostKeys = first.hostKey!.presented.map(({ key: presented }) => presented);
		const passed = await w.test({ address, hostKeys, signIn });
		assert.equal(passed.status, "passed", JSON.stringify(passed.steps));
		box = await w.make("Save SSH box", { address, hostKeys, signIn });
		await w.statusIs(box, "ready");
	});

	after(async () => {
		try {
			await w?.close();
		} finally {
			await sshd?.close();
			if (dir !== undefined) await rm(dir, { recursive: true, force: true });
		}
	});

	it("preserves 0755 and 0600, detects stale conflicts, creates new files, handles quotes/spaces, and leaves no temp files", async () => {
		const f755 = join(sshd.home, "run.sh");
		const f600 = join(sshd.home, "secret.txt");
		const fQuoted = join(sshd.home, "it's a script.sh");
		const fNew = join(sshd.home, "created.txt");
		await writeFile(f755, "#!/bin/sh\necho old\n", "utf8");
		await chmod(f755, 0o755);
		await writeFile(f600, "top secret\n", "utf8");
		await chmod(f600, 0o600);
		await writeFile(fQuoted, "#!/bin/sh\necho q1\n", "utf8");
		await chmod(fQuoted, 0o755);

		await w.t.host.root(
			async (ctx) => {
				const files = await ctx.get(Files, { workspace: w.workspace, machine: box });
				try {
					// 0755 preserved
					const o755 = await files.read({ path: f755 }, ctx);
					assert.equal(o755.kind, "text");
					const s755 = await files.save(
						{ path: f755, text: "#!/bin/sh\necho new\n", expectedVersion: o755.version },
						ctx,
					);
					assert.equal(s755.kind, "saved");
					assert.equal((await stat(f755)).mode & 0o777, 0o755);
					assert.equal(await readFile(f755, "utf8"), "#!/bin/sh\necho new\n");

					// Stale version conflict leaves file as it was
					const stale = await files.save({ path: f755, text: "stale\n", expectedVersion: o755.version }, ctx);
					assert.equal(stale.kind, "conflict");
					assert.equal(stale.current, s755.version);
					assert.equal(await readFile(f755, "utf8"), "#!/bin/sh\necho new\n");

					// 0600 preserved
					const o600 = await files.read({ path: f600 }, ctx);
					assert.equal(o600.kind, "text");
					const s600 = await files.save({ path: f600, text: "new secret\n", expectedVersion: o600.version }, ctx);
					assert.equal(s600.kind, "saved");
					assert.equal((await stat(f600)).mode & 0o777, 0o600);
					assert.equal(await readFile(f600, "utf8"), "new secret\n");

					// Path with space and single quote
					const oQ = await files.read({ path: fQuoted }, ctx);
					assert.equal(oQ.kind, "text");
					const sQ = await files.save(
						{ path: fQuoted, text: "#!/bin/sh\necho q2\n", expectedVersion: oQ.version },
						ctx,
					);
					assert.equal(sQ.kind, "saved");
					assert.equal((await stat(fQuoted)).mode & 0o777, 0o755);
					assert.equal(await readFile(fQuoted, "utf8"), "#!/bin/sh\necho q2\n");

					// Brand-new file
					const sNew = await files.save({ path: fNew, text: "hello ssh\n" }, ctx);
					assert.equal(sNew.kind, "saved");
					assert.equal(await readFile(fNew, "utf8"), "hello ssh\n");
				} finally {
					files.release();
				}
			},
			context,
			{ principal: w.owner },
		);

		// No temp files left behind
		const entries = await readdir(sshd.home);
		assert.deepEqual(
			entries.filter((name) => name.startsWith(".pi-roam-save-")),
			[],
		);
	});
});
