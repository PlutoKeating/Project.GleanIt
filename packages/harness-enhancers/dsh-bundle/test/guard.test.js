import test from "node:test";
import assert from "node:assert/strict";
import { hostOnlyReason, commandText } from "../lib/guard.js";

test("拒绝在 shell 命令里调用 glit hook", () => {
  assert.ok(hostOnlyReason("glit hook --host dsh") !== null);
  assert.ok(hostOnlyReason("/usr/local/bin/glit mcp --host dsh") !== null);
});

test("拒绝 terminal_send 的 text 里调用 glit.exe", () => {
  const args = { text: "C:\\Users\\me\\GleanIt.App\\glit.exe hook --host dsh" };
  assert.ok(commandText(args) !== null);
  assert.ok(hostOnlyReason(commandText(args)) !== null);
});

test("普通命令放行", () => {
  assert.equal(hostOnlyReason("git status"), null);
  assert.equal(hostOnlyReason("echo glit hook"), null);
});
