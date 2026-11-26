// Stands in for the Agent SDK's query(): it yields the options it was given, then each prompt message back. On a
// message whose content is "throw" it throws, and on "end" it ends, as a query does once claude exits. On "throw
// elsewhere" it throws outside the query, as an SDK's own event handler might, with the message's text in the error.
// As the SDK does, it reads the prompt apart from the query, so a query that ends leaves the prompt being read.
export function query({ prompt, options }) {
  const messages = prompt[Symbol.asyncIterator]();
  return (async function* () {
    yield { type: "stand_in_options", options };
    for (let next = await messages.next(); !next.done; next = await messages.next()) {
      const message = next.value;
      if (message.message?.content === "throw") throw new Error("the stand-in SDK failed");
      if (message.message?.content === "end") return;
      if (message.message?.content === "throw elsewhere") {
        setImmediate(() => {
          throw new Error(`the stand-in SDK could not handle ${JSON.stringify(message)}`);
        });
      }
      yield { type: "stand_in_echo", message };
    }
  })();
}
