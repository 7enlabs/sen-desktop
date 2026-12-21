// Tool-policy client tests (option A): the Settings panel caller
// sends contract + args {allow, toolRoot} to sen_tool_policy_set and
// contract only to sen_tool_policy_get, matching the Rust handlers.
import test from "node:test";
import assert from "node:assert/strict";
import { setBridgeTransport } from "../src/ipc/bridge.ts";
import type { ActionContract } from "../src/ipc/types.ts";
import { getToolPolicy, setToolPolicy } from "../src/ipc/settings-client.ts";
import { AUTO_TOOL_NAMES } from "../src/app/tool-policy-ui.ts";

function contract(): ActionContract {
  return {
    id: "c1",
    capability: "sen.session",
    capabilityVersion: "1",
    actor: "desktop",
    purpose: "tool policy settings",
    phase: "live",
    toolKind: "registered-tool",
    sideEffect: "no-side-effect",
    risk: "low",
    idempotencyKey: "k1",
    timeoutMs: 1000,
    approvalRequired: false,
    auditRequired: false,
    sessionId: "s1",
  };
}

test("tool policy get/set wire payloads match the Rust handlers", async () => {
  const seen: Array<[string, unknown]> = [];
  setBridgeTransport(async (command, args) => {
    seen.push([command, args]);
    return { allow: ["read_file"], toolRoot: "/tmp/root" };
  });
  const got = await getToolPolicy(contract());
  assert.deepEqual(got, { allow: ["read_file"], toolRoot: "/tmp/root" });
  assert.deepEqual(seen[0], ["sen_tool_policy_get", { contract: contract() }]);
  await setToolPolicy(contract(), ["read_file", "draft_note"], "/tmp/root");
  assert.deepEqual(seen[1], [
    "sen_tool_policy_set",
    {
      contract: contract(),
      args: { allow: ["read_file", "draft_note"], toolRoot: "/tmp/root" },
    },
  ]);
});

test("settings panel only offers auto-tier tools", () => {
  assert.equal(AUTO_TOOL_NAMES.length, 12);
  for (const name of AUTO_TOOL_NAMES) {
    assert.ok(!name.startsWith("send_"), name);
    assert.ok(!name.startsWith("delete_"), name);
  }
});
