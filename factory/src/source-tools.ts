import { realpathSync } from "node:fs";
import { isAbsolute, relative, resolve, sep } from "node:path";
import {
  createFindToolDefinition, createGrepToolDefinition,
  createLsToolDefinition, createReadToolDefinition,
  type ExtensionAPI,
} from "@earendil-works/pi-coding-agent";

// Register guarded copies of Pi's native tools. Native tools themselves stay
// disabled, so an extension load failure cannot expose an unguarded tool.
export default function (pi: ExtensionAPI) {
  const root = realpathSync(process.cwd());

  function assertInCheckout(path: string) {
    const subpath = relative(root, path);
    if (subpath === ".." || subpath.startsWith(`..${sep}`) || isAbsolute(subpath)) {
      throw new Error("Review tools can only access the checked-out source.");
    }
  }

  function sourcePath(path = ".") {
    const candidate = resolve(root, path.replace(/^@/, ""));
    assertInCheckout(candidate);
    const resolved = realpathSync(candidate);
    assertInCheckout(resolved);
    // Pi normalizes these spaces before opening paths. Don't allow it to resolve a different path.
    if (/[\u00A0\u2000-\u200A\u202F\u205F\u3000]/.test(resolved)) {
      throw new Error("This path cannot be passed unchanged to Pi's file tools.");
    }
    return resolved;
  }

  const read = createReadToolDefinition(root);
  pi.registerTool({ ...read, execute: (id, args, signal, update, ctx) =>
    read.execute(id, { ...args, path: sourcePath(args.path) }, signal, update, ctx) });
  const grep = createGrepToolDefinition(root);
  pi.registerTool({ ...grep, execute: (id, args, signal, update, ctx) =>
    grep.execute(id, { ...args, path: sourcePath(args.path) }, signal, update, ctx) });
  const find = createFindToolDefinition(root);
  pi.registerTool({ ...find, execute: (id, args, signal, update, ctx) =>
    find.execute(id, { ...args, path: sourcePath(args.path) }, signal, update, ctx) });
  const ls = createLsToolDefinition(root);
  pi.registerTool({ ...ls, execute: (id, args, signal, update, ctx) =>
    ls.execute(id, { ...args, path: sourcePath(args.path) }, signal, update, ctx) });
}
