// Settings panel for the wired-tool allow-list (option A).
// Only auto-tier tools can be enabled; the backend re-validates on
// every set, so this panel can never widen the policy past auto.
import type { ActionContract } from "../ipc/types.ts";
import {
  getToolPolicy,
  setToolPolicy,
  type ToolPolicyResult,
} from "../ipc/settings-client.ts";

export const AUTO_TOOL_NAMES = [
  "read_file",
  "read_status",
  "list_files",
  "list_sessions",
  "search_files",
  "search_web",
  "read_memory",
  "get_status",
  "draft_message",
  "draft_email",
  "draft_post",
  "draft_note",
] as const;

export interface ToolPolicyPanel {
  refresh(): Promise<void>;
}

export function startToolPolicyPanel(
  root: HTMLElement,
  makeContract: () => ActionContract,
  client: {
    get: (contract: ActionContract) => Promise<ToolPolicyResult>;
    set: (
      contract: ActionContract,
      allow: string[],
      toolRoot: string | null,
    ) => Promise<ToolPolicyResult>;
  } = { get: getToolPolicy, set: setToolPolicy },
): ToolPolicyPanel {
  const section = document.createElement("section");
  section.className = "tool-policy";
  const heading = document.createElement("h2");
  heading.textContent = "Tool tự động";
  const note = document.createElement("p");
  note.textContent =
    "Chỉ tool đọc và soạn nháp mới bật được. Tool gửi, mua, ký, xóa luôn phải duyệt riêng.";
  const list = document.createElement("div");
  const rootLabel = document.createElement("label");
  rootLabel.textContent = "Thư mục gốc cho tool đọc file";
  const rootInput = document.createElement("input");
  rootInput.type = "text";
  rootInput.setAttribute("aria-label", "Thư mục gốc cho tool đọc file");
  const status = document.createElement("div");
  status.className = "status";
  section.append(heading, note, list, rootLabel, rootInput, status);
  root.append(section);

  const boxes = new Map<string, HTMLInputElement>();
  for (const name of AUTO_TOOL_NAMES) {
    const label = document.createElement("label");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.dataset.tool = name;
    const text = document.createElement("span");
    text.textContent = name;
    label.append(box, text);
    list.append(label);
    boxes.set(name, box);
    box.addEventListener("change", () => void save());
  }
  rootInput.addEventListener("change", () => void save());

  function apply(policy: ToolPolicyResult): void {
    for (const [name, box] of boxes) {
      box.checked = policy.allow.includes(name);
    }
    rootInput.value = policy.toolRoot ?? "";
  }

  async function save(): Promise<void> {
    const allow = AUTO_TOOL_NAMES.filter((name) => boxes.get(name)?.checked);
    try {
      const saved = await client.set(
        makeContract(),
        [...allow],
        rootInput.value.trim() || null,
      );
      apply(saved);
      status.textContent = "Đã lưu chính sách tool.";
    } catch (error) {
      status.textContent =
        "Không lưu được: " +
        (error instanceof Error ? error.message : String(error));
    }
  }

  return {
    async refresh(): Promise<void> {
      try {
        apply(await client.get(makeContract()));
      } catch (error) {
        status.textContent =
          "Không đọc được chính sách tool: " +
          (error instanceof Error ? error.message : String(error));
      }
    },
  };
}
