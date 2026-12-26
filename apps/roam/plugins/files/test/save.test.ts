import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmod, lstat, mkdtemp, readFile, rm, stat, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { BACKGROUND_CONTEXT as context, type Reference, until, type WorkspaceId } from "@earendil-works/pi-roam/v1";
import { type MachineId, ThisDevice } from "@earendil-works/pi-roam/v1/environments";
import { OneThing } from "@earendil-works/pi-roam/v1/server";
import {
	owner,
	person,
	refused,
	type TestServer,
	testServer,
	thingsStore,
	within,
} from "@earendil-works/pi-roam/v1/testing";
import { FILES_TEXT_MAX, Files } from "../contract.ts";
import { versionOf } from "../files-object.ts";

describe("Files.save", () => {
	let root: string;
	let server: TestServer;
	let workspace: WorkspaceId;
	let machine: MachineId;
	let admin: Awaited<ReturnType<typeof owner>>;

	before(async () => {
		root = await mkdtemp(join(tmpdir(), "pi-roam-files-save-"));
		server = await testServer({}, context);
		admin = await owner(server, context);
		await server.host.root(async (ctx) => {
			const things = await thingsStore(server.host, ctx);
			workspace = things.pi;
			const one = await ctx.get(OneThing, { kind: ThisDevice.name });
			machine = (await until(one.thing, (thing) => thing !== "", within("This device", ctx))) as MachineId;
		}, context);
	});

	after(async () => {
		await server?.close(context);
		if (root !== undefined) await rm(root, { recursive: true, force: true });
	});

	it("computes SHA-256 hex version", () => {
		const bytes = new TextEncoder().encode("hello world\n");
		const expected = createHash("sha256").update(bytes).digest("hex");
		assert.equal(versionOf(bytes), expected);
	});

	function withFiles<T>(
		who: Awaited<ReturnType<typeof owner>> | Awaited<ReturnType<typeof person>>,
		fn: (files: Reference<typeof Files>, ctx: Parameters<Parameters<TestServer["host"]["root"]>[0]>[0]) => Promise<T>,
	): Promise<T> {
		return server.host.root(
			async (ctx) => {
				const files = await ctx.get(Files, { workspace, machine });
				try {
					return await fn(files, ctx);
				} finally {
					files.release();
				}
			},
			context,
			{ principal: who },
		);
	}

	it("reads version, saves atomically, and detects conflicts", async () => {
		const file = join(root, "note.txt");
		await writeFile(file, "first\n", "utf8");

		await withFiles(admin, async (files, ctx) => {
			const opened = await files.read({ path: file }, ctx);
			assert.equal(opened.kind, "text");
			assert.equal(opened.text, "first\n");
			assert.ok(opened.version);

			// Existing file without expectedVersion returns conflict and does not overwrite.
			const noVer = await files.save({ path: file, text: "oops\n" }, ctx);
			assert.equal(noVer.kind, "conflict");
			assert.equal(noVer.current, opened.version);
			assert.equal(await readFile(file, "utf8"), "first\n");

			// Save with matching expectedVersion succeeds.
			const saved = await files.save({ path: file, text: "second\n", expectedVersion: opened.version }, ctx);
			assert.equal(saved.kind, "saved");
			assert.equal(saved.size, 7);
			assert.equal(await readFile(file, "utf8"), "second\n");

			// Save with stale expectedVersion returns conflict and does not overwrite.
			const conflict = await files.save({ path: file, text: "stale\n", expectedVersion: opened.version }, ctx);
			assert.equal(conflict.kind, "conflict");
			assert.equal(conflict.current, saved.version);
			assert.equal(await readFile(file, "utf8"), "second\n");

			// Save with expectedVersion on a missing file returns conflict without creating it.
			const missing = join(root, "missing.txt");
			const missingConflict = await files.save(
				{ path: missing, text: "new\n", expectedVersion: opened.version },
				ctx,
			);
			assert.equal(missingConflict.kind, "conflict");
			assert.equal(missingConflict.current, undefined);

			// Save without expectedVersion creates a brand-new file.
			const created = await files.save({ path: missing, text: "brand new\n" }, ctx);
			assert.equal(created.kind, "saved");
			assert.equal(await readFile(missing, "utf8"), "brand new\n");
		});
	});

	it("preserves POSIX modes 0755, 0600, and 0644", async () => {
		await withFiles(admin, async (files, ctx) => {
			for (const mode of [0o755, 0o600, 0o644]) {
				const file = join(root, `mode-${mode.toString(8)}.sh`);
				await writeFile(file, "#!/bin/sh\necho old\n", "utf8");
				await chmod(file, mode);

				const opened = await files.read({ path: file }, ctx);
				assert.equal(opened.kind, "text");
				const saved = await files.save(
					{ path: file, text: "#!/bin/sh\necho new\n", expectedVersion: opened.version },
					ctx,
				);
				assert.equal(saved.kind, "saved");
				const afterMode = (await stat(file)).mode & 0o777;
				assert.equal(afterMode, mode, `expected mode ${mode.toString(8)}, got ${afterMode.toString(8)}`);
			}
		});
	});

	it("preserves CRLF, UTF-8 BOM, and empty file bytes", async () => {
		await withFiles(admin, async (files, ctx) => {
			const cases = [
				{ name: "crlf.txt", text: "line1\r\nline2\r\n" },
				{ name: "bom.txt", text: "\uFEFFhello\n" },
				{ name: "empty.txt", text: "" },
			];
			for (const { name, text } of cases) {
				const file = join(root, name);
				await writeFile(file, text, "utf8");
				const beforeBytes = await readFile(file);

				const opened = await files.read({ path: file }, ctx);
				assert.equal(opened.kind, "text");
				const saved = await files.save({ path: file, text: opened.text, expectedVersion: opened.version }, ctx);
				assert.equal(saved.kind, "saved");
				const afterBytes = await readFile(file);
				assert.deepEqual(afterBytes, beforeBytes, `bytes changed for ${name}`);
			}
		});
	});

	it("preserves symlinks when saving through a link", async () => {
		const real = join(root, "target.txt");
		const link = join(root, "link.txt");
		await writeFile(real, "orig\n", "utf8");
		await symlink(real, link);

		await withFiles(admin, async (files, ctx) => {
			const opened = await files.read({ path: link }, ctx);
			assert.equal(opened.kind, "text");
			const saved = await files.save({ path: link, text: "updated\n", expectedVersion: opened.version }, ctx);
			assert.equal(saved.kind, "saved");
			assert.equal(await readFile(real, "utf8"), "updated\n");
			assert.equal((await lstat(link)).isSymbolicLink(), true);
		});
	});

	it("refuses oversized text", async () => {
		const file = join(root, "big.txt");
		await writeFile(file, "ok\n", "utf8");

		await withFiles(admin, async (files, ctx) => {
			const huge = "a".repeat(FILES_TEXT_MAX + 1);
			await refused(files.save({ path: file, text: huge }, ctx), "invalid");
		});
	});

	it("refuses save to a folder path and to a path in a missing folder", async () => {
		await withFiles(admin, async (files, ctx) => {
			await refused(files.save({ path: root, text: "nope\n" }, ctx), "invalid");
			await refused(files.save({ path: join(root, "no-such-dir", "file.txt"), text: "nope\n" }, ctx), "invalid");
		});
	});

	it("refuses save for a Read-only user", async () => {
		const file = join(root, "ro.txt");
		await writeFile(file, "ro\n", "utf8");
		const reader = await person(server, { name: "reader-save" }, context);

		await server.host.root(
			async (ctx) => {
				await refused(ctx.get(Files, { workspace, machine }), "forbidden");
			},
			context,
			{ principal: reader },
		);
	});
});
