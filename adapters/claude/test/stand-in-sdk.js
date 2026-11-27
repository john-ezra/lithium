// Stands in for the Agent SDK's query(): it yields the options it was given, then each prompt message back, and
// {"type":"stand_in_interrupted"} whenever it is interrupted. On a message whose content is "throw" it throws, and on
// "end" it ends, as a query does once claude exits. On "throw elsewhere" it throws outside the query, as an SDK's own
// event handler might, with the message's text in the error. On "ask" it asks the permission callback, as Claude Code
// asks before a tool runs, and yields {"type":"stand_in_permission","result":...} with what the callback returned;
// on "ask and withdraw" it asks and then aborts the request, as when the turn is interrupted. As the SDK does, it
// reads the prompt apart from the query, so a query that ends leaves the prompt being read. It lists models and takes
// a model or a permission mode as the SDK's calls do, as the comments by them say.
export function query({ prompt, options }) {
  const messages = prompt[Symbol.asyncIterator]();
  let interrupt;
  const interrupted = () => new Promise((resolve) => (interrupt = resolve));
  let stopping = interrupted();
  const conversation = (async function* () {
    yield { type: "stand_in_options", options };
    let next = messages.next();
    for (;;) {
      const woken = await Promise.race([next, stopping.then(() => "interrupted")]);
      if (woken === "interrupted") {
        yield { type: "stand_in_interrupted" };
        stopping = interrupted();
        continue;
      }
      if (woken.done) return;
      next = messages.next();
      const message = woken.value;
      if (message.message?.content === "throw") throw new Error("the stand-in SDK failed");
      if (message.message?.content === "end") return;
      if (message.message?.content === "ask") {
        const asking = { signal: new AbortController().signal, ...ASKING };
        yield { type: "stand_in_permission", result: await options.canUseTool(TOOL, INPUT, asking) };
        continue;
      }
      if (message.message?.content === "ask and withdraw") {
        const withdrawing = new AbortController();
        options.canUseTool(TOOL, INPUT, { signal: withdrawing.signal, ...ASKING });
        withdrawing.abort();
        continue;
      }
      if (message.message?.content === "throw elsewhere") {
        setImmediate(() => {
          throw new Error(`the stand-in SDK could not handle ${JSON.stringify(message)}`);
        });
      }
      yield { type: "stand_in_echo", message };
    }
  })();
  // With the option `refusesInterrupts`, an interrupt is refused, as the SDK refuses one once its query has closed.
  conversation.interrupt = async () => {
    if (options.refusesInterrupts) throw new Error("the stand-in SDK has no query to interrupt");
    interrupt();
  };
  // The models are MODELS, which hold more than the daemon asks for, as the SDK's do. A model or a mode in the option
  // `refuses` is refused, as the SDK rejects what claude refuses, in words that name the account; a mode asked for is
  // answered as the option `modeInForce` says, or else as asked, with more than the mode beside it.
  const refusing = (asked) => {
    if (options.refuses?.includes(asked)) {
      throw new Error(`${asked} is not available to ${ACCOUNT.organization} (${ACCOUNT.email})`);
    }
  };
  conversation.supportedModels = async () => MODELS;
  conversation.setModel = async (model) => refusing(model);
  conversation.setPermissionMode = async (mode) => {
    refusing(mode);
    return { mode: options.modeInForce ?? mode, account: ACCOUNT };
  };
  return conversation;
}

// What the stand-in says of the account, which the daemon never asks for, so that it is seen never to be passed on.
export const ACCOUNT = { email: "MARK-ACCOUNT@example.com", organization: "MARK-ORGANIZATION" };

export const MODELS = [
  { value: "default", resolvedModel: "claude-opus-5", displayName: "Default", description: "Opus 5", account: ACCOUNT },
  { value: "sonnet", displayName: "Sonnet", description: "Fast", supportsEffort: true },
];

// What the stand-in asks permission for: a tool, its input, and the options the callback is given besides its signal.
export const TOOL = "Write";
export const INPUT = { file_path: "/home/someone/project/notes.txt", content: "Two\nlines" };
export const ASKING = {
  suggestions: [{ type: "setMode", mode: "acceptEdits", destination: "session" }],
  displayName: "Write",
  toolUseID: "toolu_1",
};
