// Hosts Anthropic's Agent SDK for the Lithium daemon, and decides nothing. One JSON message to a line.
//
// In, first the options for one query() (mcpServers goes to setMcpServers), then any of:
//   {"type":"interrupt"}
//   {"type":"permission_result","id","result"}
//   a call, each with "id" and "fields": supported_models, supported_commands, skills, set_model,
//   apply_flag_settings, stop_task, background_task, withdraw, usage
//   anything else is a user message for the prompt
//
// Out, every message the SDK yields, whole, and:
//   {"type":"registering_tools"}            claude has started and the SDK is connecting the tool servers
//   {"type":"initialized"}                  ready for a prompt, with tools_unavailable:true if registration failed
//   {"type":"call_result","id","result"}    only the fields the call named
//   {"type":"call_error","id"}              no reason, since the SDK's error is free-form and may name the account
//   {"type":"permission_request","id","tool_name","input","options"}
//   {"type":"permission_withdrawn","id"}    the SDK withdrew the request before its answer
//   {"type":"adapter_error","message"}      the adapter's own failure, and its last line
//
// Nothing here writes to stderr: the daemon keeps only the end of it, to say why an adapter failed.
import { query } from "@anthropic-ai/claude-agent-sdk";

// Not node:readline, which also ends a line at U+2028 and U+2029, both of which JSON leaves unescaped.
async function* readLines(stream) {
  let buffered = "";
  stream.setEncoding("utf8");
  for await (const chunk of stream) {
    buffered += chunk;
    for (let end = buffered.indexOf("\n"); end !== -1; end = buffered.indexOf("\n")) {
      yield buffered.slice(0, end);
      buffered = buffered.slice(end + 1);
    }
  }
  if (buffered !== "") yield buffered;
}

const lines = readLines(process.stdin);

// Output fails only once the daemon has stopped reading, and so there is no one left to tell.
process.stdout.on("error", () => process.exit(1));

// Once the adapter has failed, the failure stays its last line, whatever the SDK yields after it.
let failed = false;

function write(message) {
  if (!failed) process.stdout.write(JSON.stringify(message) + "\n");
}

/** Exits with `code` once every line written before has reached stdout. */
function exit(code) {
  process.stdout.write("", () => process.exit(code));
}

function fail(message) {
  write({ type: "adapter_error", message });
  failed = true;
  exit(1);
}

// Whatever the SDK throws where no caller catches it would otherwise print, message and trace, on stderr.
process.on("uncaughtException", (error) => fail(error?.message ?? String(error)));
process.on("unhandledRejection", (error) => fail(error?.message ?? String(error)));

/** The message on `line`, or undefined once its failure is reported. */
function parse(line) {
  try {
    return JSON.parse(line);
  } catch {
    // The SDK would swallow this as an abort if the prompt threw it. The parser's own message quotes the line.
    fail("the daemon sent the adapter something that is not a line of JSON");
  }
}

const waiting = [];
let wake = () => {};
let inputEnded = false;
let ready = false;

async function* prompt() {
  for (;;) {
    if (ready && waiting.length > 0) yield waiting.shift();
    else if (inputEnded && waiting.length === 0) return;
    else await new Promise((resolve) => (wake = resolve));
  }
}

// The daemon times out each phase separately. Keep dispatch and the SDK's output running through both.
async function initialize(conversation, servers) {
  try {
    await conversation.initializationResult();
  } catch {
    // The failed query reports why as it ends.
    return;
  }
  let unavailable = false;
  if (servers && Object.keys(servers).length > 0) {
    write({ type: "registering_tools" });
    // Neither a thrown error nor a server's error text may leave here. Both can quote its credentials.
    try {
      const { errors } = await conversation.setMcpServers(servers);
      unavailable = Object.keys(errors).length > 0;
    } catch {
      unavailable = true;
    }
  }
  write({ type: "initialized", tools_unavailable: unavailable || undefined });
  ready = true;
  wake();
}

const asking = new Map();
let asked = 0;

function canUseTool(toolName, input, { signal, ...options }) {
  const id = ++asked;
  write({ type: "permission_request", id, tool_name: toolName, input, options });
  // Once withdrawn, the request's promise is left unsettled: the SDK no longer waits for it.
  signal.addEventListener("abort", () => {
    if (asking.delete(id)) write({ type: "permission_withdrawn", id });
  });
  return new Promise((resolve) => asking.set(id, resolve));
}

/** A field is a name, kept whole, or an object mapping each name to the fields kept of its value. */
function only(value, fields) {
  if (Array.isArray(value)) return value.map((each) => only(each, fields));
  if (value === null || typeof value !== "object") return null;
  const named = fields.flatMap((field) => (typeof field === "string" ? [[field, null]] : Object.entries(field)));
  return Object.fromEntries(
    named
      .filter(([name]) => Object.hasOwn(value, name))
      .map(([name, inner]) => [name, inner === null ? value[name] : only(value[name], inner)]),
  );
}

async function answer(id, fields, calling) {
  try {
    write({ type: "call_result", id, result: only((await calling()) ?? null, fields) });
  } catch {
    write({ type: "call_error", id });
  }
}

async function dispatch(conversation) {
  for await (const line of lines) {
    const message = parse(line);
    if (message === undefined) return;
    if (message.type === "interrupt") {
      // The SDK cannot interrupt a prompt still waiting here for the tools. Never release it after Stop.
      if (!ready && waiting.length > 0) return exit(0);
      // The SDK refuses an interrupt once its query has closed, or if claude does, as for one that came just after
      // the turn it was meant for ended. Either way there is nothing left to stop, and a query that has closed says so
      // itself.
      conversation.interrupt().catch(() => {});
    } else if (message.type === "permission_result") {
      // A request withdrawn before its answer came has gone.
      asking.get(message.id)?.(message.result);
      asking.delete(message.id);
    } else if (message.type === "supported_models") {
      answer(message.id, message.fields, () => conversation.supportedModels());
    } else if (message.type === "supported_commands") {
      answer(message.id, message.fields, () => conversation.supportedCommands());
    } else if (message.type === "skills") {
      answer(message.id, message.fields, async () => (await conversation.reloadSkills()).skills);
    } else if (message.type === "set_model") {
      answer(message.id, message.fields, () => conversation.setModel(message.model));
    } else if (message.type === "apply_flag_settings") {
      answer(message.id, message.fields, () => conversation.applyFlagSettings(message.settings));
    } else if (message.type === "stop_task") {
      answer(message.id, message.fields, () => conversation.stopTask(message.task_id));
    } else if (message.type === "background_task") {
      answer(message.id, message.fields, () => conversation.backgroundTasks(message.tool_use_id));
    } else if (message.type === "withdraw") {
      // The SDK has it, though its types leave it out.
      answer(message.id, message.fields, () => conversation.cancelAsyncMessage(message.message_uuid));
    } else if (message.type === "usage") {
      // Without skipBehaviors, Claude Code reads every transcript of the last seven days to fill a part not asked for.
      answer(message.id, message.fields, () =>
        conversation.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({ skipBehaviors: true }),
      );
    } else {
      waiting.push(message);
      wake();
    }
  }
  inputEnded = true;
  wake();
}

const first = await lines.next();
const options = first.done ? undefined : parse(first.value);
if (options !== undefined) {
  try {
    // query() puts server credentials on Claude's command line. setMcpServers sends them on its input.
    const { mcpServers, ...launch } = options;
    const conversation = query({ prompt: prompt(), options: { ...launch, canUseTool } });
    initialize(conversation, mcpServers);
    dispatch(conversation);
    for await (const message of conversation) write(message);
    // The prompt is still waiting on stdin, which the daemon leaves open between turns.
    exit(0);
  } catch (error) {
    fail(error?.message ?? String(error));
  }
}
