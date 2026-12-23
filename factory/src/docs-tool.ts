import { Type } from "typebox";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const mdn = "https://raw.githubusercontent.com/mdn/content/main/files/en-us/web/javascript";
const ts = "https://raw.githubusercontent.com/microsoft/TypeScript-Website/v2/packages/documentation/copy/en/handbook-v2";
const react = "https://react.dev";
const pages = {
  "js-async": `${mdn}/reference/statements/async_function/index.md`,
  "js-promises": `${mdn}/reference/global_objects/promise/index.md`,
  "js-closures": `${mdn}/guide/closures/index.md`,
  "js-modules": `${mdn}/guide/modules/index.md`,
  "js-equality": `${mdn}/guide/equality_comparisons_and_sameness/index.md`,
  "ts-types": `${ts}/Everyday%20Types.md`,
  "ts-narrowing": `${ts}/Narrowing.md`,
  "ts-functions": `${ts}/More%20on%20Functions.md`,
  "react-hooks": `${react}/reference/rules/rules-of-hooks.md`,
  "react-effects": `${react}/reference/react/useEffect.md`,
  "react-derived-state": `${react}/learn/you-might-not-need-an-effect.md`,
  "react-state": `${react}/learn/state-as-a-snapshot.md`,
  "react-identity": `${react}/learn/preserving-and-resetting-state.md`,
  "react-keys": `${react}/learn/rendering-lists.md`,
  "react-hydration": `${react}/reference/react-dom/client/hydrateRoot.md`,
};

export default function (pi: ExtensionAPI) {
  pi.registerTool({
    name: "read_docs",
    label: "Read official documentation",
    description: "Fetch an official JavaScript, TypeScript, or React documentation page by topic. The response may be truncated.",
    parameters: Type.Object({ topic: Type.KeyOf(Type.Object(
      Object.fromEntries(Object.keys(pages).map(topic => [topic, Type.String()])),
    )) }),
    async execute(_id, { topic }, signal) {
      if (!Object.hasOwn(pages, topic)) throw new Error("Unknown documentation topic.");
      const url = pages[topic as keyof typeof pages];
      const timeout = AbortSignal.timeout(8_000);
      const response = await fetch(url, {
        redirect: "error",
        signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
      });
      if (!response.ok || !response.body) {
        throw new Error(`Could not fetch ${url} (HTTP ${response.status}).`);
      }
      const reader = response.body.getReader();
      const decoder = new TextDecoder();
      let remaining = 32 * 1024;
      let text = "";
      try {
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          text += decoder.decode(value.subarray(0, remaining), { stream: true });
          remaining -= value.length;
          if (remaining < 0) break;
        }
      } finally {
        await reader.cancel();
      }
      return {
        content: [{ type: "text", text: `Source: ${url}\n\n${text}${decoder.decode()}${remaining < 0 ? "\n\n[Truncated]" : ""}` }],
      };
    },
  });
}
