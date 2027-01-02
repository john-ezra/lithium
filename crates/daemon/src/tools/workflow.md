# Writing a workflow

A workflow is one Lua 5.4 script. Lithium runs it as a thread: the script decides what happens next, and each agent sees only the brief the script gives it. The user starts one by choosing it where they choose the model of a new thread in this project, and typing the task. A scheduled task, another workflow of the project, and an agent can [start one](#starting-a-workflow) too.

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
  local asked = {verdict = {"ship", "revise"}, findings = {"string"}}
  local review = agent{title = "Reviewer", brief = "Review the uncommitted changes. They should do this:\n\n" .. task, answer = asked}
  for attempt = 1, 3 do
    if review.answer.verdict == "ship" then break end
    agent{thread = fixer.thread, brief = "A reviewer found this. Fix it:\n\n" .. table.concat(review.answer.findings, "\n")}
    review = agent{thread = review.thread, brief = "The findings were worked on. Review the changes again.", answer = asked}
  end
  if review.answer.verdict ~= "ship" then error("The reviewer still asks for changes after three rounds.") end
  if ask{title = "Commit it?", choices = {"Yes", "No"}}.choice ~= "Yes" then
    stop("You chose not to commit.")
  end
  run("git commit -am 'Fix'")
end)
```

## The functions

- `workflow(name, {steps = {...}}, function(task, values) ... end)` is called once, and everything below only inside its function. `task` is the message the user typed, or the text it was started with. `values` is the table of named values that [another workflow](#running-another-workflow) gave with it, and nil where that gave none, or where a person, a schedule or an agent started the run. What the function returns is the run's [result](#the-result). The steps are shown from the start, before any has begun. Beside `steps` may stand:
  - `agents_at_once = 2`, how many agents and workflows started by a run may work at the same time, which is 4 where it is left out.
  - `max_calls = 2000`, how many calls of these functions a run may make before Lithium ends it as failed, so that a loop by mistake does not spend without limit. It is 500 where it is left out. Every call counts, `step` and `say` too.
- `step(name)` begins one of the declared steps and marks the one before it done. A loop may begin a step again.
- `agent{brief = ...}` gives an agent a brief and waits for its reply. It returns `{reply, thread}`, and `answer` too where you ask for one. The agent works in the run's folder, which is the project's own or the worktree the user chose, and knows nothing of the workflow or of other agents. It has the permission mode the user chose for the run. Also:
  - `thread = earlier.thread` sends the brief to an agent this workflow started before, which remembers the conversation. Give only `brief` and `answer` with it. What `thread` holds is text to hand back as it came.
  - `answer = {verdict = {"ship", "revise"}, findings = {"string"}}` has the agent answer in that shape, so that the script can branch on it, as [below](#an-answer-in-a-shape).
  - `title` names it for the user.
  - `agent`, `model` and `options` (such as `{effort = "high"}`) choose what it runs on, by the ids the `orchestrator_capabilities` tool lists. Leave them out to use the project's own choice.
  - `machine = "build-box"` starts it on another machine of the group, as [below](#on-another-machine).
- `run_workflow{name = ..., task = ..., values = {...}}` runs another workflow of this project and waits for it, as [below](#running-another-workflow). `values` may be left out. It returns `{result, values, stopped}`.
- `run(command)` runs a command line in the user's shell, in the run's folder, and waits for it. It returns `{ok, code, output}`. `output` is what it printed to both outputs, its last 64 KB, without the final newline. A command that exits with another code than 0 is not an error: look at `ok`. Unless the run has full access, the user is asked before each command. `run(command, {machine = "build-box"})` runs it on another machine of the group, as [below](#on-another-machine).
- `run{"git", "-C", folder, "status"}` is `run` with a list in place of the command line: a program and then its arguments. Each argument reaches the program exactly as it is, since no shell reads it: a space, a quote or a `$` in one means nothing, and neither does a `*` or a `|`. An item is text or a number, and a number is given as its digits, without a `.0`. An empty list, a nil between two items and any other kind of item are errors. The program is the one the user's shell would find by that name, though never an alias or a function of the shell's. One that is not found is no error: `ok` is false and `output` says so. The rest is as for a command line, and a machine goes after the list: `run({"git", "fetch"}, {machine = "build-box"})`.
- `read(path)` returns the text of a file in the run's folder, or nil where there is no such file, and never asks the user. An empty file gives `""`, which Lua takes as true. `path` is from the run's folder, such as `"stages/01/CONTRACT.md"`, and one that leads outside it, by `..` or a link too, is an error. So is a folder, a file that is not text, and one over 256 KB: use `run` for those. `read(path, {machine = "build-box"})` reads the file on another machine of the group, as [below](#on-another-machine).
- `ask{title = "Ship it?", choices = {"Yes", "No"}}` asks the user and waits. It returns `{choice, text}`, where both are the choice. The user may write an answer instead. One that matches a choice counts as that choice, whatever its case, the space around it or a closing `.`, `!` or `?`: `no` and `NO.` both give `"No"`. Where it fits two choices that way, only an exact match counts. Anything else, such as `n` or `no, make it bold`, leaves `choice` nil and gives what they wrote in `text`, so test for the choice that lets the run go on.
- `say(text)` shows the user a message, in Markdown.
- `parallel({function() ... end, function() ... end})` does several pieces of work at once and waits for all of them, as [below](#several-at-once).
- `stop(reason)` ends the run at once and shows the reason. Nothing can catch it, except that a workflow that runs this one goes on. A stopped run ends as done, so use it only for an ending the user chose, or where there is nothing to do.
- `error(reason)` is how a script fails its run, and shows the reason. Use it where the work did not succeed, so that the run shows as failed.

An agent or a workflow that fails, a command the user does not allow, a file that cannot be read, and any Lua error end the run as failed, with the message shown. To go on instead, use `local ok, result = pcall(agent, {brief = ...})`, or `pcall` with a function of your own around several calls. Where `ok` is false, `result` is the reason, as text.

## The result

What the function given to `workflow` returns is the run's result: text or a number, shown to the user as the run's last message. After it may come a table of named values for a workflow that runs this one: `return report, {merged = true}`, or `return nil, {merged = true}` where there is nothing to read. Returning a table as the result, or anything after it but a table of [what can be a value](#running-another-workflow), fails the run. Lua's `gsub` gives a count after its text, so put a call to it in parentheses to return the text alone: `return (report:gsub("\n+", "\n"))`.

- A workflow that runs this one is given exactly what was returned, and nothing where nothing was. It never sees what `say` showed. Return what its script needs to go on as values, such as whether the work succeeded, and leave the result for people to read: a script that looks for a word in it will misread it sooner or later.
- Nobody else is given the values. They are dropped where a person, a schedule or an agent started the run, so say in the result whatever those should know.
- An agent that runs this one is told the result too. Where nothing was returned, it is told the last thing the run said, as with any subagent.
- The user is left reading the result. Once a run has ended, the apps fold everything before its last message into one line, what `say` showed included. So return the report the run was for, which is shown in Markdown as `say` is and can hold a Markdown table, and use `say` for progress along the way. Where nothing is returned, the last thing said is what stays in view.

## Running another workflow

```lua
local landed = run_workflow{
  name = "Land a change",
  task = "Land pull request 1052.",
  values = {pull = 1052, labels = {"docs", "small"}},
}
if landed.stopped then stop("Nothing landed: " .. landed.stopped) end
if not landed.values.merged then error("It did not land:\n\n" .. landed.result) end
```

The one it runs has those values after its task, and returns values of its own after its result:

```lua
workflow("Land a change", {steps = {"Merge"}}, function(task, values)
  local pull = values and values.pull or task:match("%d+")
  if not pull then stop("The task names no pull request.") end
  step("Merge")
  for _, label in ipairs(values and values.labels or {}) do run{"gh", "pr", "edit", pull, "--add-label", label} end
  local merged = run{"gh", "pr", "merge", pull, "--squash"}
  if not merged.ok then return "Pull request " .. pull .. " did not merge:\n\n" .. merged.output, {merged = false} end
  return "Pull request " .. pull .. " is merged.", {merged = true}
end)
```

- `name` is the workflow's name as the project lists it, and `task` is the text its function is given first, which the user reads as the run's first message. `title` names the run for the user, who sees it as a subagent of this one.
- `values`, which may be left out, is what its function is given second. Put there what its script goes by, such as a number, a branch or a list, rather than in sentences it has to pick apart. The user is not shown values, so the task still says what the run is for. A workflow that a person can start too has to do without them, as the one above does.
- Values go both ways by the same rules. They are a table with text for its names, holding text, numbers, `true` and `false`, and lists and tables of those, at most 16 tables deep and 256 KB in all. Anything else, such as a function or a list with a nil in it, is an error that says which value is wrong. The other script has a copy. Lithium does not check which names are there: one that was not given is nil.
- `result` is what the other workflow's function returned, as text: nil where it returned nothing, and `""`, which Lua takes as true, where it returned empty text, as a command that printed nothing gives. What it said with `say` is never in it.
- `values` in what comes back is the table the other function returned after its result, and nil where it returned none.
- `stopped` is the reason where the run ended itself with `stop`, and nil otherwise; `result` and `values` are then nil.
- A run that fails, or that the user stops, raises an error here with the reason, as an agent that fails does. So does a name the project does not have.
- It works in the same folder and with the same permissions as this run. Ending this run ends it too.
- A workflow cannot run itself, whether directly or through another one it runs. Use a loop.
- Each `run_workflow` counts as one call toward this run's `max_calls` and holds one of its `agents_at_once` places until it ends. The other run has limits of its own, so four at once that each start four agents are sixteen agents.
- It runs the version saved when it starts.

## Starting a workflow

- On a schedule: `schedule_task` with `workflowId`, and the task as its `prompt`. Each run is a new thread. Nobody may be there to answer `ask`, so leave it out of a workflow meant for a schedule.
- From an agent: `delegate_task` with `agent` set to `workflow` and `model` to the workflow's id under `target`. `task` is its task, and the run's [result](#the-result), or that it stopped and why, comes back as any subagent's reply does.

## An answer in a shape

`reply` is prose, and a script that looks for a word in it will misread it sooner or later. Where the script decides by what an agent says, name the shape of the answer in `answer`, and read it from `answer` in what `agent` returns. Write the shape as the answer itself would look, a table of named fields, with one of these in place of each value:

- `"string"`, `"number"` or `"boolean"`.
- A list of two or more texts, such as `{"ship", "revise"}`, for exactly one of them.
- A list of one thing, for a list of any length of those: `{"string"}`, or `{{file = "string", line = "number"}}` for a list of tables.
- A table of named fields.

```lua
local review = agent{
  brief = "Review the uncommitted changes. Say \"revise\" only for a fault a user would meet.",
  answer = {verdict = {"ship", "revise"}, findings = {{file = "string", problem = "string"}}},
}
for _, finding in ipairs(review.answer.findings) do say(finding.file .. ": " .. finding.problem) end
```

- Lithium tells the agent the shape and how to hand the answer in. Your brief says what the fields mean and when to choose what.
- Every field is always there. For one that may have nothing to say, tell the agent to give `""` or an empty list.
- An answer in another shape is refused, and the agent told why. One that ends its turn with no answer accepted is asked for it twice more, without doing the work again. Then the call fails, as for any agent that fails, and `pcall` can catch it.
- The shape is checked, and what the answer claims is not. Check work with `read` or `run`.
- `answer` is for one message. Give it again with `thread` to have another.

## Several at once

`parallel` takes a list of functions, its branches, and returns a list of what each returned, in the order you wrote them, whichever ended first. A branch is ordinary script: it can start an agent, check its work and send it a fix. Build the list with a loop where the number of pieces is not fixed:

```lua
workflow("Document modules", {steps = {"Write", "Combine"}, agents_at_once = 2}, function(task)
  step("Write")
  local branches = {}
  for i, module in ipairs{"auth", "billing", "search"} do
    branches[i] = function()
      local file = "docs/" .. module .. ".md"
      local writer = agent{title = "Write " .. module, brief = task .. "\n\nCover only the module " .. module .. ". Write to " .. file .. " and change no other file."}
      if (read(file) or "") == "" then
        agent{thread = writer.thread, brief = file .. " is missing or empty. Write it."}
      end
      return file .. ":\n" .. writer.reply
    end
  end
  local written = parallel(branches)

  step("Combine")
  say(agent{title = "Combine", brief = "Write docs/index.md from these:\n\n" .. table.concat(written, "\n\n")}.reply)
end)
```

- Give `parallel` functions, not calls: `parallel{function() return agent{brief = "..."} end}`. `parallel{agent{brief = "..."}}` would run the agent first, and is an error.
- Start as many branches as there is work. Only `agents_at_once` agents and workflows work at a time, and the next one asked for begins when one of them ends. The user sees which wait. An agent that waits for the user to allow something keeps its place. Commands do not count toward it.
- One agent does one thing at a time. If two branches send to the same one, the second brief waits for the reply to the first.
- All agents on one machine work in the same folder, so give each files of its own.
- If a branch fails, the others still run to their end, and then `parallel` raises an error that says which failed and why, which fails the run. To keep what the others returned, catch the failure inside the branch: `function() local ok, result = pcall(agent, {brief = "..."}) return ok and result.reply or "Failed: " .. result end`.
- A branch that returns nothing has `false` in the list.
- `step` in a branch says where that branch is, so several steps can be under way at once, and a step is done when no branch is in it. Where the branches do the same kind of work, call `step` once before `parallel`.
- `stop` in a branch ends the whole run, and what the other branches have at work is stopped. If several branches ask the user something, the user is asked one at a time.

## On another machine

In a group, `agent`, `run` and `read` take the name of a machine to work on, so that a run started on one machine can build or test on another, or have an agent work there:

```lua
local commit = run("git rev-parse HEAD").output
run("git push origin HEAD")
local tested = 'git fetch origin && git checkout --detach "$1" && npm test'
local tests = run({"sh", "-c", tested, "sh", commit}, {machine = "build-box"})
if not tests.ok then error("The tests fail on build-box:\n\n" .. tests.output) end
```

```lua
local builder = agent{machine = "build-box", title = "Build", brief = "Build the app as the README says, and fix what stops the build. Say what you changed."}
agent{thread = builder.thread, brief = "Commit what you changed and push it, and say to which branch."}
```

- The name is the one this machine's group has for the other machine, which the `environment_links` tool lists. This machine's own name means here, so a workflow the group shares works from whichever machine starts it.
- The command runs, the file is read, and the agent works, in the project’s own folder on that machine as it stands there, whatever folder the run has here. The same project can have folders on both machines without Git.
- Lithium moves no file between the machines. What this run changed is on the other machine only once the script has put it there, as the example does with Git: committed and pushed here, fetched and checked out there. Files Git ignores, such as installed packages, are each machine's own.
- Unless the run has full access, the user is asked before each command, and allowing one for the session allows it on that machine alone. `read` never asks.
- An agent there has the run's permission mode and takes one of its `agents_at_once` places, as any agent of the run does. `agent`, `model` and `options` are that machine's, by the ids `orchestrator_capabilities` lists for it. Left out, the agent runs on that machine's own choice for the project.
- A later brief goes to it with `thread` alone, as to any agent: `thread` says which machine the agent is on, and `machine` beside it is an error.
- `answer` asks an agent there for an answer in a shape, as it asks one here. The agent hands it in on its own machine and Lithium brings it to the run. A machine whose Lithium is too old to do that raises an error that says so.
- A machine that is not in the group, cannot be reached, takes no work, or has no matching project folder or more than one, raises an error that says which, and `pcall` can catch it.
- A command goes on if the link to its machine drops, and the run waits for the link and then has what came of it. Stopping the run ends the command there. If the other machine's Lithium restarts, the command was cut off with it and starts again.
- An agent goes on too if the link drops, and stopping the run stops it there. One that hands in its answer while the link is down may be told that nothing waits for it, and is then asked for the answer again once the link is back. If the other machine's Lithium restarts, the agent was cut off with it and its call fails, as for any agent that fails. Once the user resumes the run, the agent has its brief again in the same thread.
- `run_workflow` takes no machine. The workflow it runs works on this run's machine, and names machines itself.

## What to know

- Check an agent's work with `read` or `run`, not by its reply: `if (read("report.md") or "") == "" then error("There is no report.") end`. Use `read`, not a command such as `cat` or `test`, which the user may be asked about. To write a file, use `run` or have an agent do it.
- A file can be there from an earlier run. Where that matters, have `run` remove it before the agent starts.
- Give a command its values as a list, and never join them into a command line, since a branch, a path or an agent's words may hold anything: `run{"git", "switch", branch}`. Where a command needs the shell, as for a pipe or to write a file, give it a fixed script with the values after it, which reads them as `"$1"` and on: `run{"sh", "-c", 'printf "%s\n" "$1" > "$2"', "sh", text, path}`. The text after the script only names it in errors. A program still reads its own options, so where a value could begin with `-`, put `--` before it if the program takes that.
- The script has `string`, `table`, `math` and `utf8`, and the basics such as `pairs`, `pcall` and `tostring`. It has no `os`, `io`, `require`, `load`, `print`, `coroutine` or random numbers: whatever it needs from outside comes from `read`, `run`, `agent`, `run_workflow` or `ask`. `pairs` goes over keys in order.
- Lithium can restart in the middle. It runs the script again from the top and gives it every answer it had, so nothing that finished is done twice. A workflow this one runs goes on in the same way, with the values it was given, and its result is waited for. An agent or a command that was at work is given its brief or started again, except an agent whose `answer` was accepted, so write commands that can be run twice. A command or an agent on another machine goes on there meanwhile, and is not started or given its brief again.
- A script that works for 10 seconds without calling one of these functions, or uses more than 64 MB, is stopped.
- In a group, the project's other machines with full access receive each workflow saved here. Do not write in a folder or program that only this machine has. Where two machines changed one while apart, both are kept, and the earlier is listed with `copyOf`. Combine the two with the user, then delete it.
- Saving checks the script and refuses one that does not load, saying why. It runs only what stands outside the function given to `workflow`, where plain Lua such as tables and helper functions may stand.
- The user can resume a thread's last run where it failed, with `/resume`. No tool does this. The script saved by then runs from the top with every answer the failed run had, except that the last call before the failure is made again, and in `parallel` the last call of each function that failed. So to mend a run that failed, change only what comes after the calls that went well: where the script no longer makes those calls with the same arguments and in the same order, the run cannot be resumed. An error in the script itself can be mended without any call made again. A new message in the thread starts the workflow again from the top.
- A run keeps the script it started with. Saving a change takes effect from the next run, or when a failed run is resumed.
