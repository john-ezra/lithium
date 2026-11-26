// Loaded with --import, so that the adapter runs unchanged against the stand-in SDK, with no SDK installed.
import { registerHooks } from "node:module";

const standIn = new URL("./stand-in-sdk.js", import.meta.url).href;

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "@anthropic-ai/claude-agent-sdk") return { url: standIn, shortCircuit: true };
    return nextResolve(specifier, context);
  },
});
