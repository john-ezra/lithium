// Stands in for the Agent SDK's query(): it yields the options it was given, then each prompt message back, and
// throws on a message whose content is "throw". On "throw elsewhere" it throws outside the query, as an SDK's own
// event handler might, with the message's text in the error.
export function query({ prompt, options }) {
  return (async function* () {
    yield { type: "stand_in_options", options };
    for await (const message of prompt) {
      if (message.message?.content === "throw") throw new Error("the stand-in SDK failed");
      if (message.message?.content === "throw elsewhere") {
        setImmediate(() => {
          throw new Error(`the stand-in SDK could not handle ${JSON.stringify(message)}`);
        });
      }
      yield { type: "stand_in_echo", message };
    }
  })();
}
