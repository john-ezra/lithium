// Hosts Anthropic's Agent SDK for the Lithium daemon, which holds every decision. The first line on stdin is the
// options for one query(), passed on untouched but for the permission callback, which JSON cannot carry. Each later
// line is {"type":"interrupt"}, which interrupts the query; {"type":"permission_result","id":...,"result":...}, the
// daemon's answer to a permission request; a call of the query's, {"type":"supported_models","id":...,"fields":...},
// {"type":"supported_commands","id":...,"fields":...}, {"type":"skills","id":...,"fields":...}, which reloads the
// skills and lists them, {"type":"set_model","id":...,"model":...,"fields":...},
// {"type":"apply_flag_settings","id":...,"settings":...,"fields":...},
// {"type":"stop_task","id":...,"task_id":...,"fields":...}, or {"type":"usage","id":...,"fields":...}, which asks for
// the plan's usage limits without the SDK's scan of local transcripts, which the adapter answers with
// {"type":"call_result","id":...,"result":...}, holding only the fields named of what the SDK answered, or with
// {"type":"call_error","id":...}, which says nothing of why, since what the SDK's error says is free-form and may name
// the account; or else a user message for its prompt. Once the SDK says claude has started, the adapter writes
// {"type":"initialized"}, with nothing of what the SDK answered, which names the account. Every message the SDK
// yields goes to stdout whole, one line each, and when the query ends, the adapter exits. Each time the SDK asks
// permission, the adapter writes {"type":"permission_request","id":...,"tool_name":...,"input":...,"options":...},
// with what the callback was given but its signal, and returns the result the daemon answers with; if the SDK
// withdraws the request first, the adapter writes {"type":"permission_withdrawn","id":...}. A failure of the
// adapter itself is one line, {"type":"adapter_error","message":...}, and then the adapter exits. It writes nothing
// to stderr itself: the daemon keeps only the end of what reaches there, to say why an adapter failed.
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

// The user messages the daemon sent that the prompt has yet to yield, and how to wake a prompt waiting for one.
const waiting = [];
let wake = () => {};
let inputEnded = false;

async function* prompt() {
  for (;;) {
    if (waiting.length > 0) yield waiting.shift();
    else if (inputEnded) return;
    else await new Promise((resolve) => (wake = resolve));
  }
}

// The permission requests the daemon has yet to answer, by the id the adapter gave each.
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

/**
 * `value` with only `fields` of each object it is, or holds as a list, and nothing that is not asked for. A field is
 * a name, kept whole, or an object whose every name is kept with only the fields it maps to, the same way.
 */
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

/** Answers the daemon's call `id` with what `calling` comes to, with only `fields` of it, or else that it failed. */
async function answer(id, fields, calling) {
  try {
    write({ type: "call_result", id, result: only((await calling()) ?? null, fields) });
  } catch {
    write({ type: "call_error", id });
  }
}

/** Hands each line after the options to `conversation`, the query, or to its prompt, until the input ends. */
async function dispatch(conversation) {
  for await (const line of lines) {
    const message = parse(line);
    if (message === undefined) return;
    if (message.type === "interrupt") {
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
    const conversation = query({ prompt: prompt(), options: { ...options, canUseTool } });
    // The SDK waits for claude to start for as long as it takes, which a prompt only its own machine shows can make for
    // ever, so the daemon, which gives up on it, is told when it has. A query that fails first says so as it ends.
    conversation.initializationResult().then(
      () => write({ type: "initialized" }),
      () => {},
    );
    dispatch(conversation);
    for await (const message of conversation) write(message);
    // The prompt is still waiting on stdin, which the daemon leaves open between turns.
    exit(0);
  } catch (error) {
    fail(error?.message ?? String(error));
  }
}
