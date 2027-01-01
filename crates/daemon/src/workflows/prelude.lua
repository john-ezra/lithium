-- Runs ahead of every workflow, as one function of what Lithium gives it. Whatever could differ between two readings of
-- one record is taken away or put in order here: Lithium reruns a script from its top after a restart, and the script has
-- to ask for the same things in the same order.
local declare = ...

local error, getmetatable, next, pcall, rawget, setmetatable, tostring, type =
  error, getmetatable, next, pcall, rawget, setmetatable, tostring, type
local yield = coroutine.yield
local find, format, gsub, pack, sort, unpack =
  string.find, string.format, string.gsub, table.pack, table.sort, table.unpack

for _, name in ipairs { "collectgarbage", "coroutine", "dofile", "load", "loadfile", "print", "require", "warn" } do
  _G[name] = nil
end
math.random, math.randomseed, string.dump = nil, nil, nil

-- Lua prints where a table or a function lies in memory, which is somewhere else each time.
local function shown(value)
  local kind = type(value)
  if kind ~= "table" and kind ~= "function" and kind ~= "userdata" and kind ~= "thread" then return tostring(value) end
  local meta = getmetatable(value)
  if type(meta) == "table" and rawget(meta, "__tostring") then return tostring(value) end
  return kind
end

_G.tostring = shown

function string.format(text, ...)
  if type(text) == "string" and find(gsub(text, "%%%%", ""), "%%[^%a]*p") then
    error("string.format has no %p in a workflow", 2)
  end
  local given = pack(...)
  for at = 1, given.n do
    local kind = type(given[at])
    if kind ~= "string" and kind ~= "number" then given[at] = kind == "nil" and "nil" or shown(given[at]) end
  end
  return format(text, unpack(given, 1, given.n))
end

-- Lua keeps a table's keys in an order that changes with each start.
local RANK = { number = 1, string = 2, boolean = 3 }

local function keys(of, level)
  local found, count = {}, 0
  for key in next, of do
    if not RANK[type(key)] then
      error("a workflow goes over the keys of a table in order, and a " .. type(key) .. " used as a key has none", level + 1)
    end
    count = count + 1
    found[count] = key
  end
  sort(found, function(a, b)
    local first, second = RANK[type(a)], RANK[type(b)]
    if first ~= second then return first < second end
    if first == 3 then return a and not b end
    return a < b
  end)
  return found
end

function _G.pairs(of)
  local meta = getmetatable(of)
  if type(meta) == "table" and rawget(meta, "__pairs") then return rawget(meta, "__pairs")(of) end
  if type(of) ~= "table" then error("pairs takes a table, not a " .. type(of), 2) end
  local found, at = keys(of, 2), 0
  return function()
    while true do
      at = at + 1
      local key = found[at]
      if key == nil then return nil end
      local value = rawget(of, key)
      if value ~= nil then return key, value end
    end
  end, of, nil
end

function _G.next(of, after)
  if type(of) ~= "table" then error("next takes a table, not a " .. type(of), 2) end
  local found = keys(of, 2)
  local at = 1
  if after ~= nil then
    while found[at] ~= nil and found[at] ~= after do at = at + 1 end
    at = at + 1
  end
  local key = found[at]
  if key ~= nil then return key, rawget(of, key) end
end

-- Lua runs a finalizer when it collects garbage, which is not at the same place each time.
function _G.setmetatable(of, meta)
  if type(meta) == "table" and rawget(meta, "__gc") ~= nil then error("a workflow has no __gc", 2) end
  return setmetatable(of, meta)
end

-- Lua's own runs the handler where a script whose time is up cannot be stopped.
function _G.xpcall(run, handler, ...)
  local ran = pack(pcall(run, ...))
  if ran[1] then return unpack(ran, 1, ran.n) end
  return false, handler(ran[2])
end

-- Each branch of a script is a coroutine, which hands Lithium what it asks for and goes on with the answer. What fails is
-- a plain string that names the script's line.
local function asking(name, one)
  return function(...)
    local given = pack(...)
    if one and given.n ~= 1 then error(name .. " takes one argument", 2) end
    local done, answer = yield(name, given[1], given[2])
    if not done then error(answer, 2) end
    return answer
  end
end

_G.step = asking("step", true)
_G.agent = asking("agent", true)
_G.run = asking("run")
_G.run_workflow = asking("run_workflow", true)
_G.read = asking("read", true)
_G.ask = asking("ask", true)
_G.say = asking("say", true)
_G.stop = asking("stop", true)
_G.parallel = asking("parallel", true)

function _G.workflow(name, declared, body)
  local why = declare(name, declared, body)
  if why then error(why, 2) end
end
