# Writing a workflow

A workflow is one Lua 5.4 script. Lithium runs it as a thread: the script decides what happens next, and each agent sees only the brief the script gives it. The user starts one by choosing it where they choose the model of a new thread in this project, and typing the task.

```lua
workflow("Fix and review", {steps = {"Fix", "Test", "Review"}}, function(task)
  step("Fix")
  local fixer = agent{title = "Fixer", brief = "Fix this, and say what you changed:\n\n" .. task}

  step("Test")
  local tests = run("cargo test")
  for attempt = 1, 3 do
    if tests.ok then break end
    agent{thread = fixer.thread, brief = "The tests fail. Fix the cause.\n\n" .. tests.output}
    tests = run("cargo test")
  end
  if not tests.ok then error("The tests still fail after three attempts.") end

  step("Review")
  local review = agent{title = "Reviewer", brief = "Review the uncommitted changes. They should do this:\n\n" .. task}
  say(review.reply)
  if ask{title = "Commit it?", choices = {"Yes", "No"}}.choice ~= "Yes" then
    stop("You chose not to commit.")
  end
  run("git commit -am 'Fix'")
end)
```

## The functions

- `workflow(name, {steps = {...}}, function(task) ... end)` is called once, and everything below only inside its function. `task` is the message the user typed. The steps are shown from the start, before any has begun.
- `step(name)` begins one of the declared steps and marks the one before it done. A loop may begin a step again.
- `agent{brief = ...}` gives an agent a brief and waits for its reply. It returns `{reply, thread}`. The agent works in the run's folder, which is the project's own or the worktree the user chose, and knows nothing of the workflow or of other agents. It has the permission mode the user chose for the run. Also:
  - `thread = earlier.thread` sends the brief to an agent this workflow started before, which remembers the conversation. Give only `brief` with it.
  - `title` names it for the user.
  - `agent`, `model` and `options` (such as `{effort = "high"}`) choose what it runs on, by the ids the `orchestrator_capabilities` tool lists. Leave them out to use the project's own choice.
- `run(command)` runs a command line in the user's shell, in the run's folder, and waits for it. It returns `{ok, code, output}`. `output` is what it printed to both outputs, its last 64 KB, without the final newline. A command that exits with another code than 0 is not an error: look at `ok`. Unless the run has full access, the user is asked before each command.
- `read(path)` returns the text of a file in the run's folder, or nil where there is no such file, and never asks the user. An empty file gives `""`, which Lua takes as true. `path` is from the run's folder, such as `"stages/01/CONTRACT.md"`, and one that leads outside it, by `..` or a link too, is an error. So is a folder, a file that is not text, and one over 256 KB: use `run` for those.
- `ask{title = "Ship it?", choices = {"Yes", "No"}}` asks the user and waits. It returns `{choice, text}`, where both are the choice. The user may write an answer instead: `choice` is then nil and `text` is what they wrote, so test for the choice that lets the run go on.
- `say(text)` shows the user a message, in Markdown.
- `stop(reason)` ends the run at once and shows the reason. Nothing can catch it. A stopped run ends as done, so use it only for an ending the user chose, or where there is nothing to do.
- `error(reason)` is how a script fails its run, and shows the reason. Use it where the work did not succeed, so that the run shows as failed.

An agent that fails, a command the user does not allow, a file that cannot be read, and any Lua error end the run as failed, with the message shown. To go on instead, use `local ok, result = pcall(agent, {brief = ...})`.

## What to know

- Check an agent's work with `read` or `run`, not by its reply: `if (read("report.md") or "") == "" then error("There is no report.") end`. Use `read`, not a command such as `cat` or `test`, which the user may be asked about. To write a file, use `run` or have an agent do it.
- Put text into a command only through a quoting function, since a brief or a file name may hold anything: `local function quoted(text) return "'" .. text:gsub("'", "'\\''") .. "'" end`.
- The script has `string`, `table`, `math` and `utf8`, and the basics such as `pairs`, `pcall` and `tostring`. It has no `os`, `io`, `require`, `load`, `print`, `coroutine` or random numbers: whatever it needs from outside comes from `read`, `run`, `agent` or `ask`. `pairs` goes over keys in order.
- Lithium can restart in the middle. It runs the script again from the top and gives it every answer it had, so nothing that finished is done twice. An agent or a command that was at work is given its brief or started again, so write commands that can be run twice.
- A script that works for 10 seconds without calling one of these functions, or uses more than 64 MB, is stopped. It may make 10,000 calls.
- One thing runs at a time.
- In a group, the project's other full machines receive each workflow saved here. Do not write in a folder or program that only this machine has. Where two machines changed one while apart, both are kept, and the earlier is listed with `copyOf`. Combine the two with the user, then delete it.
- Saving checks the script and refuses one that does not load, saying why. It runs only what stands outside the function given to `workflow`, where plain Lua such as tables and helper functions may stand.
- A run that ended is not resumed. A new message in its thread starts the workflow again from the top.
- A run keeps the script it started with. Saving a change takes effect from the next run.
