import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstat, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { BACKGROUND_CONTEXT as context, type Host, isChordError, type Reference, type WorkspaceId } from "@earendil-works/pi-roam/v1";
import { type MachineId, ThisDevice } from "@earendil-works/pi-roam/v1/environments";
import { owner, person, refused, type TestServer, testServer } from "@earendil-works/pi-roam/v1/testing";
import { FILES_TEXT_MAX, Files } from "../contract.ts";
import { versionOf } from "../files-object.ts";

describe("Files.save", () => {
	let root: string;
	let server: TestServer;
	let host: Host;
	let workspace: WorkspaceId;
	let machine: MachineId;

	before(async () => {
		root = await mkdtemp(join(tmpdir(), "pi-roam-files-save-"));
		server = await testServer();
		host = server.host;
		workspace = server.workspace;
		machine = ThisDevice;
	});

	after(async () => {
		await server?.close();
		if (root !== undefined) await rm(root, { recursive: true, force: true });
	});

	it("computes SHA-256 hex version", () => {
		const bytes = new TextEncoder().encode("hello world\n");
		const expected = createHash("sha256").update(bytes).digest("hex");
		assert.equal(versionOf(bytes), expected);
	});

	it("reads version, saves atomically, and detects conflicts", async () => {
		const file = join(root, "note.txt");
		await writeFile(file, "first\n", "utf8");

		const files: Reference<typeof Files> = await host.get(Files, { workspace, machine }, owner());
		try {
			const opened = await files.read({ path: file }, context);
			assert.equal(opened.kind, "text");
			assert.equal(opened.text, "first\n");
			assert.ok(opened.version);

			// Save with matching expectedVersion succeeds.
			const saved = await files.save(
				{ path: file, text: "second\n", expectedVersion: opened.version },
				context,
			);
			assert.equal(saved.kind, "saved");
			assert.equal(saved.size, 7);
			assert.equal(await readFile(file, "utf8"), "second\n");

			// Save with stale expectedVersion returns conflict and does not overwrite.
			const conflict = await files.save(
				{ path: file, text: "stale\n", expectedVersion: opened.version },
				context,
			);
			assert.equal(conflict.kind, "conflict");
			assert.equal(conflict.current, saved.version);
			assert.equal(await readFile(file, "utf8"), "second\n");

			// Save with expectedVersion on a missing file returns conflict without creating it.
			const missing = join(root, "missing.txt");
			const missingConflict = await files.save(
				{ path: missing, text: "new\n", expectedVersion: opened.version },
				context,
			);
			assert.equal(missingConflict.kind, "conflict");
			assert.equal(missingConflict.current, undefined);
		} finally {
			files.release();
		}
	});

	it("preserves symlinks when saving through a link", async () => {
		const real = join(root, "target.txt");
		const link = join(root, "link.txt");
		await writeFile(real, "orig\n", "utf8");
		await symlink(real, link);

		const files: Reference<typeof Files> = await host.get(Files, { workspace, machine }, owner());
		try {
			const opened = await files.read({ path: link }, context);
			assert.equal(opened.kind, "text");
			const saved = await files.save(
				{ path: link, text: "updated\n", expectedVersion: opened.version },
				context,
			);
			assert.equal(saved.kind, "saved");
			assert.equal(await readFile(real, "utf8"), "updated\n");
			assert.equal((await lstat(link)).isSymbolicLink(), true);
		} finally {
			files.release();
		}
	});

	it("refuses oversized text", async () => {
		const file = join(root, "big.txt");
		await writeFile(file, "ok\n", "utf8");

		const files: Reference<typeof Files> = await host.get(Files, { workspace, machine }, owner());
		try {
			const huge = "a".repeat(FILES_TEXT_MAX + 1);
			await refused(
				() => files.save({ path: file, text: huge }, context),
				(error) => isChordError(error) && error.code === "invalid",
			);
		} finally {
			files.release();
		}
	});

	it("refuses save for a Read-only user", async () => {
		const file = join(root, "ro.txt");
		await writeFile(file, "ro\n", "utf8");
		const reader = person("reader-save");

		const files: Reference<typeof Files> = await host.get(Files, { workspace, machine }, reader);
		try {
			await refused(
				() => files.save({ path: file, text: "nope\n" }, context),
				(error) => isChordError(error) && error.code === "forbidden",
			);
		} finally {
			files.release();
		}
	});
});
