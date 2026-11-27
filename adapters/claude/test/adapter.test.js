// Runs the adapter as the daemon does, a process fed lines on stdin, with the SDK replaced by a stand-in.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { test } from "node:test";
import { ASKING, INPUT, MODELS, TOOL } from "./stand-in-sdk.js";

const adapter = new URL("../main.js", import.meta.url).pathname;
const standIn = new URL("./use-stand-in.js", import.meta.url).pathname;

// Far longer than any test takes on a heavily loaded machine, so that only an adapter that has hung is given up on.
const HANG = 30_000;

/** A fresh adapter, killed if it is still running after `HANG`, and then marked `killed`. */
function spawnAdapter() {
  return spawn(process.execPath, ["--import", standIn, adapter], { stdio: ["pipe", "pipe", "pipe"], timeout: HANG });
}

const timedOut = (waitingFor) => new Error(`timed out after ${HANG / 1000} s waiting for ${waitingFor}`);

/**
 * Writes `lines` to a fresh adapter and resolves, once it has ended, to what it wrote and how it exited. Its input is
 * closed after them, or with `open`, left open, as the daemon leaves it between turns, so that the lines must end the
 * query themselves.
 */
function run(lines, { open = false } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawnAdapter();
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => (stdout += chunk));
    child.stderr.on("data", (chunk) => (stderr += chunk));
    child.on("error", reject);
    child.on("close", (code) => {
      if (child.killed) reject(timedOut("the adapter to end"));
      else resolve({ code, stdout, stderr });
    });
    const input = lines.map((line) => line + "\n").join("");
    if (open) child.stdin.write(input);
    else child.stdin.end(input);
  });
}

const options = { cwd: "/home/someone/project", nested: { list: [1, "two", null] }, flag: false };
const message = (content) => ({ type: "user", message: { role: "user", content }, parent_tool_use_id: null });

test("the options and every message reach the SDK whole, and each message it yields is one line", async () => {
  const first = message("Line one\nline two, with   and \"quotes\"");
  const second = message([{ type: "text", text: "Blocks too" }]);

  const { code, stdout, stderr } = await run([options, first, second].map((line) => JSON.stringify(line)));

  assert.equal(code, 0, stderr);
  assert.ok(stdout.endsWith("\n"));
  assert.deepEqual(
    stdout.trimEnd().split("\n").map((line) => JSON.parse(line)),
    [
      { type: "stand_in_options", options },
      { type: "stand_in_echo", message: first },
      { type: "stand_in_echo", message: second },
    ],
  );
});

// The adapter reports its own failures on stdout, where the daemon reads them, and writes nothing to stderr.
test("a failure of the SDK is reported as one line, logs nothing, and ends the adapter", async () => {
  const { code, stdout, stderr } = await run([JSON.stringify(options), JSON.stringify(message("throw"))]);

  const lines = stdout.trimEnd().split("\n").map((line) => JSON.parse(line));
  assert.notEqual(code, 0);
  assert.equal(lines.at(-1).type, "adapter_error");
  assert.match(lines.at(-1).message, /the stand-in SDK failed/);
  assert.equal(stderr, "");
});

test("a line that is not JSON is reported, without what it held, as one line and ends the adapter", async () => {
  const { code, stdout, stderr } = await run([JSON.stringify(options), "{a secret that is not json"]);

  const lines = stdout.trimEnd().split("\n").map((line) => JSON.parse(line));
  assert.notEqual(code, 0);
  assert.equal(lines.at(-1).type, "adapter_error");
  assert.match(lines.at(-1).message, /not a line of JSON/);
  assert.doesNotMatch(stdout + stderr, /secret/);
});

// The options carry the daemon's whole environment for claude, its secrets with it.
test("options that are not JSON are reported, without what they held, as one line and end the adapter", async () => {
  const { code, stdout, stderr } = await run(['{"env":{"ANTHROPIC_API_KEY":"a secret"} cut short']);

  const lines = stdout.trimEnd().split("\n").map((line) => JSON.parse(line));
  assert.notEqual(code, 0);
  const failure = "the daemon sent the adapter something that is not a line of JSON";
  assert.deepEqual(lines, [{ type: "adapter_error", message: failure }]);
  assert.doesNotMatch(stdout + stderr, /secret/);
});

test("an adapter whose input closes before any options ends quietly", async () => {
  const { code, stdout } = await run([]);

  assert.equal(code, 0);
  assert.equal(stdout, "");
});

// As when the daemon is killed: what the adapter writes has nowhere to go, and it does not turn to stderr.
test("an adapter whose output is closed ends without writing anything to stderr", async () => {
  const { code, stderr } = await new Promise((resolve, reject) => {
    const child = spawnAdapter();
    let stderr = "";
    child.stderr.on("data", (chunk) => (stderr += chunk));
    child.on("error", reject);
    child.on("close", (code) => (child.killed ? reject(timedOut("the adapter to end")) : resolve({ code, stderr })));
    child.stdout.destroy();
    child.stdin.write(JSON.stringify(options) + "\n" + JSON.stringify(message("Unheard")) + "\n");
  });

  assert.notEqual(code, null, "the adapter did not end by itself");
  assert.equal(stderr, "");
});

test("an error thrown outside the query is reported as one line, without the trace, and ends the adapter", async () => {
  const { code, stdout, stderr } = await run([JSON.stringify(options), JSON.stringify(message("throw elsewhere"))]);

  const lines = stdout.trimEnd().split("\n").map((line) => JSON.parse(line));
  assert.notEqual(code, 0);
  assert.equal(lines.at(-1).type, "adapter_error");
  assert.equal(stderr, "");
});

/**
 * A fresh adapter, to be fed lines one at a time and read one line at a time, as the daemon does. Reading past the
 * last line of an adapter that has ended fails.
 */
function start() {
  const child = spawnAdapter();
  const written = [];
  let wake = () => {};
  let ended = false;
  let buffered = "";
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr += chunk));
  child.on("close", () => {
    ended = true;
    wake();
  });
  child.stdout.on("data", (chunk) => {
    buffered += chunk;
    for (let end = buffered.indexOf("\n"); end !== -1; end = buffered.indexOf("\n")) {
      written.push(JSON.parse(buffered.slice(0, end)));
      buffered = buffered.slice(end + 1);
    }
    wake();
  });
  return {
    send: (message) => child.stdin.write(JSON.stringify(message) + "\n"),
    async next() {
      while (written.length === 0) {
        if (ended) throw child.killed ? timedOut("the adapter's next line") : new Error("the adapter ended");
        await new Promise((resolve) => (wake = resolve));
      }
      return written.shift();
    },
    /** Resolves, once the adapter has ended by itself, to the lines it wrote that were not read, and its stderr. */
    async rest() {
      while (!ended) await new Promise((resolve) => (wake = resolve));
      if (child.killed) throw timedOut("the adapter to end");
      return { lines: written.splice(0), stderr };
    },
    end: () => child.kill(),
  };
}

// The query is ended only once the interrupt has shown, since a query that ends first may never yield it. Had the
// interrupt also reached the prompt, the stand-in would echo it before ending.
test("an interrupt line interrupts the query and never reaches its prompt", async () => {
  const running = start();
  running.send(options);
  running.send({ type: "interrupt" });
  assert.deepEqual(await running.next(), { type: "stand_in_options", options });
  assert.deepEqual(await running.next(), { type: "stand_in_interrupted" });

  running.send(message("end"));
  assert.deepEqual((await running.rest()).lines, []);
});

// An interrupt can reach the adapter just after the turn it was for has ended, when the SDK may refuse it. That is
// no failure of the adapter's, and the next message is answered as usual. The query is ended only once that answer
// has shown: ended in the same write, the adapter could exit before a refusal that failed it was reported.
test("an interrupt the SDK refuses changes nothing, and the next message is answered", async () => {
  const refusing = { ...options, refusesInterrupts: true };
  const running = start();
  running.send(refusing);
  running.send({ type: "interrupt" });
  running.send(message("Next"));
  assert.deepEqual(await running.next(), { type: "stand_in_options", options: refusing });
  assert.deepEqual(await running.next(), { type: "stand_in_echo", message: message("Next") });

  running.send(message("end"));
  assert.deepEqual(await running.rest(), { lines: [], stderr: "" });
});

test("a permission request goes to the daemon as a line, and its answer goes back to the SDK whole", async () => {
  const running = start();
  running.send(options);
  running.send(message("ask"));
  assert.deepEqual(await running.next(), { type: "stand_in_options", options });

  const request = await running.next();
  const result = { behavior: "deny", message: "The user said no.", interrupt: false };
  running.send({ type: "permission_result", id: request.id, result });
  const answered = await running.next();
  running.end();

  assert.deepEqual(request, { type: "permission_request", id: request.id, tool_name: TOOL, input: INPUT, options: ASKING });
  assert.deepEqual(answered, { type: "stand_in_permission", result });
});

test("a request the SDK withdraws is withdrawn from the daemon, and a late answer to it is passed over", async () => {
  const running = start();
  running.send(options);
  running.send(message("ask and withdraw"));
  await running.next();

  const request = await running.next();
  const withdrawn = await running.next();
  running.send({ type: "permission_result", id: request.id, result: { behavior: "allow" } });
  running.send(message("After"));
  const after = await running.next();
  running.end();

  assert.equal(request.type, "permission_request");
  assert.deepEqual(withdrawn, { type: "permission_withdrawn", id: request.id });
  assert.deepEqual(after, { type: "stand_in_echo", message: message("After") });
});

// The daemon keeps an adapter's input open between turns, so only the adapter's ending tells it the query is over.
test("an adapter whose query ends exits once every line it wrote is out, though its input is still open", async () => {
  // Longer than a pipe holds, so that an adapter exiting before its output is out would cut it short.
  const first = message("Answered at length. ".repeat(20000));

  const { code, stdout, stderr } = await run([options, first, message("end")].map((line) => JSON.stringify(line)), {
    open: true,
  });

  assert.equal(code, 0, `the adapter did not end by itself: ${stderr}`);
  assert.deepEqual(
    stdout.trimEnd().split("\n").map((line) => JSON.parse(line)),
    [
      { type: "stand_in_options", options },
      { type: "stand_in_echo", message: first },
    ],
  );
});

// The adapter passes each call on and its answer back, by the id the daemon gave it, with only the fields the daemon
// asked for: what the SDK holds beside them, such as the account it is signed in to, never reaches the daemon.
test("the models are listed with only the fields asked for, and a model and a mode are set, by their ids", async () => {
  const running = start();
  running.send({ ...options, modeInForce: "default" });
  await running.next();

  running.send({ type: "supported_models", id: 1, fields: ["value", "displayName", "description", "resolvedModel"] });
  const listed = await running.next();
  running.send({ type: "set_model", id: 2, model: "sonnet", fields: [] });
  const model = await running.next();
  running.send({ type: "set_permission_mode", id: 3, mode: "acceptEdits", fields: ["mode"] });
  const mode = await running.next();
  running.end();

  const fields = ({ value, displayName, description, resolvedModel }) => ({ value, displayName, description, resolvedModel });
  const expected = MODELS.map(fields).map((model) => JSON.parse(JSON.stringify(model)));
  assert.deepEqual(listed, { type: "call_result", id: 1, result: expected });
  assert.deepEqual(model, { type: "call_result", id: 2, result: null });
  assert.deepEqual(mode, { type: "call_result", id: 3, result: { mode: "default" } });
  assert.doesNotMatch(JSON.stringify([listed, model, mode]), /MARK/);
});

// What the SDK's error says is free-form and may name the account, so nothing of it crosses: only that the call
// failed.
test("a call the SDK refuses is answered as failed, with nothing of why, and the adapter goes on", async () => {
  const running = start();
  running.send({ ...options, refuses: ["opus", "plan"] });
  await running.next();

  running.send({ type: "set_model", id: 7, model: "opus", fields: [] });
  const model = await running.next();
  running.send({ type: "set_permission_mode", id: 8, mode: "plan", fields: ["mode"] });
  const mode = await running.next();
  running.send(message("After"));
  const after = await running.next();
  running.send(message("end"));
  const { lines, stderr } = await running.rest();

  assert.deepEqual(model, { type: "call_error", id: 7 });
  assert.deepEqual(mode, { type: "call_error", id: 8 });
  assert.deepEqual(after, { type: "stand_in_echo", message: message("After") });
  assert.doesNotMatch(JSON.stringify([model, mode, ...lines]) + stderr, /MARK/);
});
