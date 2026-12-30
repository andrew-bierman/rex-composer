-- Unit tests for lua/rex_composer.lua (run with `luajit tests/lua_unit.lua`).
package.path = "./lua/?.lua;" .. package.path

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format("%s: expected %s, got %s", msg or "assert_eq", tostring(expected), tostring(actual)), 2)
  end
end

local function assert_list_eq(actual, expected, msg)
  assert_eq(#actual, #expected, (msg or "list") .. " length")
  for i = 1, #expected do
    assert_eq(actual[i], expected[i], (msg or "list") .. "[" .. i .. "]")
  end
end

local function assert_throws(fn, substr, msg)
  local ok, err = pcall(fn)
  if ok then
    error((msg or "assert_throws") .. ": expected error, succeeded", 2)
  end
  if substr and not tostring(err):find(substr, 1, true) then
    error(string.format("%s: expected error containing %q, got %q", msg or "assert_throws", substr, tostring(err)), 2)
  end
end

local M = require("rex_composer")

-- 1. M.resolve_binary: Amber .amber/bin, AMBER_PREFIX, XDG_DATA_HOME, ~/.bun/bin
do
  local existing = {
    ["/amber/prefix/bin/rex-composer-pixel"] = true,
    ["/xdg/data/rex/plugins/.amber/bin/rex-composer-pixel"] = true,
    ["/home/u/.local/share/rex/plugins/.amber/bin/rex-composer"] = true,
    ["/home/u/.bun/bin/rex-composer-pixel"] = true,
    ["/home/u/.local/bin/rex-composer"] = true,
  }
  local function exists_from(set)
    return function(p) return set[p] == true end
  end

  assert_eq(
    M.resolve_binary("rex-composer-pixel", {
      home = "/home/u",
      path = "/usr/bin:/bin",
      amber_prefix = "/amber/prefix",
      xdg_data_home = "/xdg/data",
      exists = exists_from(existing),
    }),
    "/amber/prefix/bin/rex-composer-pixel",
    "AMBER_PREFIX takes precedence over XDG_DATA_HOME and ~/.bun/bin"
  )

  assert_eq(
    M.resolve_binary("rex-composer-pixel", {
      home = "/home/u",
      path = "/usr/bin:/bin",
      amber_prefix = "",
      xdg_data_home = "/xdg/data",
      exists = exists_from(existing),
    }),
    "/xdg/data/rex/plugins/.amber/bin/rex-composer-pixel",
    "XDG_DATA_HOME .amber/bin"
  )

  assert_eq(
    M.resolve_binary("rex-composer-pixel", {
      home = "/home/u",
      path = "/usr/bin:/bin",
      amber_prefix = "",
      xdg_data_home = "",
      exists = exists_from(existing),
    }),
    "/home/u/.bun/bin/rex-composer-pixel",
    "~/.bun/bin fallback"
  )

  assert_eq(
    M.resolve_binary("rex-composer", {
      home = "/home/u",
      path = "/usr/bin:/bin",
      amber_prefix = "",
      xdg_data_home = "",
      exists = exists_from(existing),
    }),
    "/home/u/.local/share/rex/plugins/.amber/bin/rex-composer",
    "~/.local/share/rex/plugins/.amber/bin fallback"
  )
end

-- 2. M.command and M.pixel_command
do
  local opts = {
    bin = "/usr/local/bin/rex-composer",
    after = "close",
    confirm = "auto",
    enter = true,
    enter_delay_ms = 80,
    transparent = true,
    agents = { "aider" },
    ledger_dir = nil,
    no_history = false,
    mouse = true,
    wrap = true,
    history_file = nil,
    editor = "auto",
  }
  local ctx = { block_id = "block:1", session_id = "session:1" }

  assert_list_eq(
    M.command(opts, ctx),
    {
      "/usr/local/bin/rex-composer",
      "--target", "block:1",
      "--session", "session:1",
      "--after", "close",
      "--confirm", "auto",
      "--enter-delay-ms", "80",
      "--agent", "aider",
      "--editor", "auto",
    },
    "M.command"
  )

  -- tostring(1e14) is "1e+14", which the sidecar's integer flag cannot read.
  local slow = {}
  for k, v in pairs(opts) do slow[k] = v end
  slow.enter_delay_ms = 1e14
  local function flag_value(cmd)
    for i, a in ipairs(cmd) do if a == "--enter-delay-ms" then return cmd[i + 1] end end
  end
  assert_eq(flag_value(M.command(slow, ctx)), "100000000000000", "large delay in command")
  assert_eq(flag_value(M.pixel_command(slow, ctx, "px")), "100000000000000", "large delay in pixel_command")

  assert_list_eq(
    M.pixel_command(opts, ctx, "/home/u/.bun/bin/rex-composer-pixel"),
    {
      "/home/u/.bun/bin/rex-composer-pixel",
      "open",
      "--target", "block:1",
      "--session", "session:1",
      "--after", "close",
      "--confirm", "auto",
      "--enter-delay-ms", "80",
      "--agent", "aider",
      "--transparent",
    },
    "M.pixel_command default"
  )

  opts.enter = false
  opts.transparent = false
  opts.theme = "tokyo-night"
  opts.no_history = true
  opts.history_file = "/tmp/hist.jsonl"
  assert_list_eq(
    M.pixel_command(opts, ctx, "/bin/rex-composer-pixel"),
    {
      "/bin/rex-composer-pixel",
      "open",
      "--target", "block:1",
      "--session", "session:1",
      "--after", "close",
      "--confirm", "auto",
      "--enter-delay-ms", "80",
      "--no-enter",
      "--agent", "aider",
      "--theme", "tokyo-night",
      "--no-history",
      "--history-file", "/tmp/hist.jsonl",
    },
    "M.pixel_command with no-enter, no-transparent, theme, history"
  )

  opts.mouse = false
  opts.wrap = false
  opts.ledger_dir = "/data/ledger"
  opts.editor = "builtin"
  assert_list_eq(
    M.command(opts, ctx),
    {
      "/usr/local/bin/rex-composer",
      "--target", "block:1",
      "--session", "session:1",
      "--after", "close",
      "--confirm", "auto",
      "--enter-delay-ms", "80",
      "--no-enter",
      "--agent", "aider",
      "--ledger-dir", "/data/ledger",
      "--no-history",
      "--no-mouse",
      "--no-wrap",
      "--history-file", "/tmp/hist.jsonl",
      "--editor", "builtin",
    },
    "M.command with every option set"
  )

  -- Which shell history flags a set of options becomes.
  local function shell_flags(no_shell_history, shell_history)
    local run, flags = {}, {}
    for k, v in pairs(opts) do run[k] = v end
    run.no_shell_history, run.shell_history = no_shell_history, shell_history
    for _, a in ipairs(M.pixel_command(run, ctx, "px")) do
      assert(not a:find("shell-history", 1, true), "the pixel host has no shell history flags")
    end
    local cmd = M.command(run, ctx)
    for i, a in ipairs(cmd) do
      if a == "--no-shell-history" then flags[#flags + 1] = a end
      if a == "--shell-history" then flags[#flags + 1] = a .. " " .. cmd[i + 1] end
    end
    return flags
  end
  local saved_getenv = os.getenv
  os.getenv = function(name) return name == "HOME" and "/home/u" or nil end
  assert_list_eq(shell_flags(false, nil), {}, "default shell history")
  assert_list_eq(shell_flags(true, nil), { "--no-shell-history" }, "no_shell_history")
  assert_list_eq(shell_flags(false, { "~/.zsh_history", "/data/bash_history" }),
    { "--shell-history /home/u/.zsh_history", "--shell-history /data/bash_history" }, "shell_history")
  assert_list_eq(shell_flags(false, {}), { "--no-shell-history" }, "an empty shell_history reads nothing")
  assert_list_eq(shell_flags(true, { "/data/bash_history" }), { "--no-shell-history" }, "no_shell_history wins")
  os.getenv = saved_getenv
end

-- 3. Mock rex global for M.setup and composer_open action tests
local registered_actions = {}
local split_calls = {}
local layer_calls = {}
local binds = {}
local logs = {}
-- Every block the action tests aim at is in window:target; window:active has none.
local session_view = { windows = {
  { window_id = "window:active", layers = { { blocks = { { block_id = "block:elsewhere" } } } } },
  { window_id = "window:target", layers = { { blocks = {} } } },
} }
for _, id in ipairs({ "b", "t2", "t4", "t6", "t7" }) do
  local blocks = session_view.windows[2].layers[1].blocks
  blocks[#blocks + 1] = { block_id = "block:" .. id }
end
local exec_handler = function() return { ok = true } end
local process_reply = { foreground = { name = "zsh", argv0 = "zsh" } }

_G.rex = {
  action = function(spec)
    registered_actions[spec.name] = spec
  end,
  bind = function(key, action) binds[#binds + 1] = key .. " " .. action end,
  exec = function(cmd, opts)
    return exec_handler(cmd, opts)
  end,
  block = {
    call = function()
      return process_reply
    end,
  },
  layout = {
    block = function(spec) return spec end,
  },
  log = function(level, message) logs[#logs + 1] = level .. " " .. message end,
  session = {
    view = function() return session_view end,
    new_split = function(spec)
      split_calls[#split_calls + 1] = spec
      return { ok = true }, nil
    end,
    new_layer = function(spec)
      layer_calls[#layer_calls + 1] = spec
      return { ok = true }, nil
    end,
  },
}

-- M.resolve_placement unit tests
assert_eq(M.resolve_placement({ placement = "panel" }, false), "panel", "panel forces panel even for tui")
assert_eq(M.resolve_placement({ placement = "panel" }, true), "panel", "panel with pixel")
assert_eq(M.resolve_placement({ placement = "split" }, true), "split", "split forces split even for pixel")
assert_eq(M.resolve_placement({ placement = "split" }, false), "split", "split with tui")
assert_eq(M.resolve_placement({ placement = "auto" }, true), "panel", "auto with pixel -> panel")
assert_eq(M.resolve_placement({ placement = "auto" }, false), "split", "auto with tui -> split")

-- Validation in setup
assert_throws(function() M.setup({ renderer = "bogus" }) end, "invalid renderer", "invalid renderer")
assert_throws(function() M.setup({ transparent = "yes" }) end, "transparent must be a boolean", "invalid transparent")
assert_throws(function() M.setup({ theme = 123 }) end, "theme must be a string", "invalid theme")
assert_throws(function() M.setup({ placement = "floating" }) end, "invalid placement", "invalid placement")
assert_throws(function() M.setup({ panel_bounds = { 0.1, 0.2, 0.3 } }) end, "4-element array", "invalid panel_bounds length")
assert_throws(function() M.setup({ panel_bounds = { 0.1, 0.2, 0, 0.3 } }) end, "width and height must be > 0", "zero panel_bounds width")
assert_throws(function() M.setup({ panel_bounds = { -0.1, 0.2, 0.5, 0.3 } }) end, "between 0 and 1", "negative panel_bounds")

assert_throws(function() M.setup({ confirm = "alway" }) end, "invalid confirm", "invalid confirm")
assert_throws(function() M.setup({ agents = "aider" }) end, "agents must be a list", "agents as a string")
assert_throws(function() M.setup({ agents = { 1 } }) end, "agents must be a list", "agents with a number")
for _, delay in ipairs({ -1, 1.5, "80", 2 ^ 53 + 2, 1e30, 1 / 0 }) do
  assert_throws(function() M.setup({ enter_delay_ms = delay }) end, "enter_delay_ms", "invalid enter_delay_ms")
end

assert_throws(function() M.setup({ panel_bounds = { 0.5, 0.5, 0.8, 0.8 } }) end, "fit in the window", "panel outside window")
-- NaN fails every comparison, so a range check written as `v < 0 or v > 1` lets it through.
assert_throws(function() M.setup({ panel_bounds = { 0, 0, 0 / 0, 0.5 } }) end, "between 0 and 1", "NaN panel_bounds width")
assert_throws(function() M.setup({ panel_bounds = { 0 / 0, 0, 0.5, 0.5 } }) end, "between 0 and 1", "NaN panel_bounds x")
assert_throws(function() M.setup({ ratio = 2 }) end, "ratio must be", "setup ratio")
assert_throws(function() M.setup({ after = "cloze" }) end, "invalid after", "setup after")
assert_throws(function() M.setup({ ledger_dir = 5 }) end, "ledger_dir must be a string", "setup ledger_dir")
for _, name in ipairs({ "enter", "mouse", "wrap", "no_history", "no_shell_history" }) do
  assert_throws(function() M.setup({ [name] = "false" }) end, name .. " must be a boolean", "quoted " .. name)
end
for _, files in ipairs({ "~/.zsh_history", { zsh = "~/.zsh_history" }, { "/a", extra = "/b" } }) do
  assert_throws(function() M.setup({ shell_history = files }) end, "shell_history must be a list", "shell_history shape")
end
for _, path in ipairs({ "", ".zsh_history", "-x", 5, false }) do
  assert_throws(function() M.setup({ shell_history = { path } }) end, "must start with / or ~/", "shell_history path")
end
M.setup({ shell_history = {} })
M.setup({ shell_history = { "~/.zsh_history", "/data/bash_history" }, no_shell_history = true })
assert_eq(#logs, 0, "valid options log nothing")
-- Rex 1.0.1 drops rex.log while it loads the config, so the warning also goes
-- to stderr: the server's log, and what `rex config check` prints.
do
  local saved_stderr, written = io.stderr, {}
  io.stderr = { write = function(_, text) written[#written + 1] = text end }
  local ok, err = pcall(M.setup, { no_histroy = true })
  local saved_log = rex.log
  rex.log = nil
  local ok_without_log, err_without_log = pcall(M.setup, { no_histroy = true })
  rex.log = saved_log
  io.stderr = saved_stderr
  assert(ok, "unknown option must not fail setup: " .. tostring(err))
  assert(ok_without_log, "unknown option without rex.log: " .. tostring(err_without_log))
  assert_list_eq(logs, { "warn rex-composer: ignoring unknown option no_histroy" }, "unknown option")
  assert_list_eq(written, {
    "rex-composer: ignoring unknown option no_histroy\n",
    "rex-composer: ignoring unknown option no_histroy\n",
  }, "unknown option on stderr, with and without rex.log")
end

-- Options that used to pass setup and then did nothing, or broke the sidecar.
assert_throws(function() M.setup({ agents = { aider = true } }) end, "agents must be a list", "agents as a map")
assert_throws(function() M.setup({ agents = { "aider", extra = "x" } }) end, "agents must be a list", "agents with a named key")
assert_throws(function() M.setup({ agents = { "-x" } }) end, 'agents must be process names, got "-x"', "agent read as a flag")
assert_throws(function() M.setup({ agents = { "" } }) end, "agents must be process names", "empty agent")
assert_throws(function() M.setup("ctrl+alt+e") end, "setup takes a table of options, got string", "setup with a string")
M.setup(nil)
M.setup({ agents = { "aider", "my-agent" } })

M.setup({ key = "ctrl+alt+e" })
assert_list_eq(binds, { "ctrl+alt+e composer_open" }, "key option binds the action")

-- bin for one renderer is never run with the other's arguments
do
  local home_getenv = os.getenv
  os.getenv = function(name) return name == "HOME" and "/nonexistent" or nil end
  exec_handler = function() return { ok = true } end
  local function command_for(bin, renderer)
    split_calls, layer_calls = {}, {}
    M.setup({ bin = bin })
    registered_actions.composer_open.run({ block_id = "block:b", session_id = "session:b" }, { renderer = renderer })
    return (split_calls[1] or layer_calls[1]).layout.options.command
  end
  local pixel = command_for("/b/rex-composer", "pixel")
  assert_eq(pixel[1]:match("[^/]+$"), "rex-composer-pixel", "tui bin with renderer=pixel")
  assert_eq(pixel[2], "open", "pixel subcommand")
  local tui = command_for("/b/rex-composer-pixel", "tui")
  assert_eq(tui[1]:match("[^/]+$"), "rex-composer", "pixel bin with renderer=tui")
  assert_eq(command_for("/b/my-build", "tui")[1], "/b/my-build", "custom name applies to the tui")
  os.getenv = home_getenv
end

-- renderer = "tui", placement = "auto" -> split
do
  split_calls = {}
  layer_calls = {}
  exec_handler = function(cmd)
    if cmd[1]:match("rex%-composer$") and cmd[2] == "--version" then
      return { ok = true }
    end
    return nil, "unexpected exec"
  end
  M.setup({ renderer = "tui", bin = "/opt/bin/rex-composer" })
  registered_actions.composer_open.run({ block_id = "block:t1", session_id = "session:s1" }, {})
  assert_eq(#split_calls, 1, "tui split count")
  assert_eq(#layer_calls, 0, "tui layer count")
  assert_eq(split_calls[1].layout.options.command[1], "/opt/bin/rex-composer", "tui bin")
end

-- renderer = "pixel", placement = "auto" -> panel (new_layer)
do
  split_calls = {}
  layer_calls = {}
  exec_handler = function(cmd)
    if cmd[1]:match("rex%-composer%-pixel$") and cmd[2] == "--version" then
      return { ok = true }
    end
    return nil, "not found"
  end
  M.setup({ renderer = "pixel", bin = "/opt/bin/rex-composer-pixel", transparent = true })
  registered_actions.composer_open.run({ block_id = "block:t2", session_id = "session:s2" }, {})
  assert_eq(#layer_calls, 1, "pixel auto layer count")
  assert_eq(#split_calls, 0, "pixel auto split count")
  assert_eq(layer_calls[1].session_id, "session:s2", "pixel layer session_id")
  assert_eq(layer_calls[1].window_id, "window:target", "panel opens over the target, not the active window")
  assert_eq(layer_calls[1].focus, true, "pixel layer focus")
  assert_list_eq(layer_calls[1].bounds, { 0.12, 0.56, 0.76, 0.36 }, "default panel_bounds")
  assert_eq(layer_calls[1].layout.options.command[1], "/opt/bin/rex-composer-pixel", "pixel bin")
  assert_eq(layer_calls[1].layout.options.command[2], "open", "pixel subcommand")
end

-- renderer = "auto" falls back to tui -> split
do
  split_calls = {}
  layer_calls = {}
  exec_handler = function(cmd)
    if cmd[1]:match("rex%-composer%-pixel") then
      return { ok = false, stderr = "missing" }
    end
    return { ok = true }
  end
  M.setup({ renderer = "auto" })
  registered_actions.composer_open.run({ block_id = "block:t3", session_id = "session:s3" }, {})
  assert_eq(#split_calls, 1, "auto fallback split count")
  assert_eq(#layer_calls, 0, "auto fallback layer count")
  assert_eq(split_calls[1].layout.options.command[1]:match("rex%-composer$"), "rex-composer", "auto fallback to tui")
end

-- renderer = "auto" uses bin ending with -pixel when available -> panel
do
  split_calls = {}
  layer_calls = {}
  exec_handler = function() return { ok = true } end
  M.setup({ renderer = "auto", bin = "/custom/rex-composer-pixel" })
  registered_actions.composer_open.run({ block_id = "block:t4", session_id = "session:s4" }, {})
  assert_eq(#layer_calls, 1, "auto -pixel layer count")
  assert_eq(layer_calls[1].layout.options.command[1], "/custom/rex-composer-pixel", "auto uses -pixel bin")
  assert_eq(layer_calls[1].layout.options.command[2], "open", "auto uses open subcommand")
end

-- placement = "split" forces new_split even with pixel; args.placement overrides setup
do
  split_calls = {}
  layer_calls = {}
  exec_handler = function() return { ok = true } end
  M.setup({
    renderer = "pixel",
    bin = "/opt/bin/rex-composer-pixel",
    placement = "split",
    panel_bounds = { 0.1, 0.5, 0.8, 0.4 },
  })
  registered_actions.composer_open.run({ block_id = "block:t5", session_id = "session:s5" }, {})
  assert_eq(#split_calls, 1, "placement=split uses new_split")
  assert_eq(#layer_calls, 0, "placement=split does not call new_layer")

  registered_actions.composer_open.run({ block_id = "block:t6", session_id = "session:s6" }, { placement = "panel" })
  assert_eq(#layer_calls, 1, "args.placement=panel overrides setup")
  assert_list_eq(layer_calls[1].bounds, { 0.1, 0.5, 0.8, 0.4 }, "custom panel_bounds")
end

-- placement = "panel" forces new_layer even with tui
do
  split_calls = {}
  layer_calls = {}
  exec_handler = function() return { ok = true } end
  M.setup({ renderer = "tui", bin = "/opt/bin/rex-composer", placement = "panel" })
  registered_actions.composer_open.run({ block_id = "block:t7", session_id = "session:s7" }, {})
  assert_eq(#layer_calls, 1, "placement=panel with tui uses new_layer")
  assert_eq(#split_calls, 0, "placement=panel with tui does not use new_split")
end

-- Guard against rex-composer-pixel in active composer check
do
  process_reply = { foreground = { name = "rex-composer-pixel", argv0 = "rex-composer-pixel" } }
  M.setup({ renderer = "pixel" })
  assert_throws(function()
    registered_actions.composer_open.run({ block_id = "block:t5", session_id = "session:s5" }, {})
  end, "already a composer", "guard rejects rex-composer-pixel")
  -- A program that only lives in a rex-composer directory is a normal target.
  process_reply = { foreground = { name = "mytool", argv0 = "/src/rex-composer/bin/mytool" } }
  M.setup({ renderer = "tui" })
  registered_actions.composer_open.run({ block_id = "block:t5", session_id = "session:s5" }, {})
  process_reply = { foreground = { name = "zsh", argv0 = "zsh" } }
end

-- A history file directly under / keeps its active markers in /active, where the
-- sidecar writes them; the parent of "/hist.jsonl" is "", not ".".
do
  local saved_open = io.open
  io.open = function(path, mode)
    if path == "/active/block_t5" then
      return { close = function() end, read = function() return "4242" end }
    end
    return saved_open(path, mode)
  end
  M.setup({ history_file = "/hist.jsonl" })
  local ok, err = pcall(registered_actions.composer_open.run, { block_id = "block:t5", session_id = "session:s5" }, {})
  io.open = saved_open
  assert(not ok and tostring(err):find("already a composer", 1, true),
    "a marker in /active refuses the composer: " .. tostring(err))
end

-- A marker holding pid 0 (or one too big for a pid_t) is no process. `kill -0 0`
-- signals the caller's whole process group and succeeds, which would refuse
-- every composer for good; the sidecar ignores such a marker too.
do
  local saved_open = io.open
  for _, bad in ipairs({ "0", "00", "99999999999" }) do
    io.open = function(path, mode)
      if path == "/active/block_t5" then
        return { close = function() end, read = function() return bad end }
      end
      return saved_open(path, mode)
    end
    M.setup({ history_file = "/hist.jsonl" })
    exec_handler = function() return { ok = true } end
    local ok, err = pcall(registered_actions.composer_open.run, { block_id = "block:t5", session_id = "session:s5" }, {})
    io.open = saved_open
    assert(ok, "marker " .. bad .. " is not a live composer: " .. tostring(err))
  end
end

-- Amber passes only the checkout; the copy it built beats an older one on PATH.
do
  local saved_open = io.open
  io.open = function(path, mode)
    if path == "/custom/.amber/bin/rex-composer" then
      return { close = function() end, read = function() return "#" end }
    end
    return saved_open(path, mode)
  end
  split_calls = {}
  M.setup({}, { name = "rex-composer", dir = "/custom/andrew-bierman/rex-composer" })
  registered_actions.composer_open.run({ block_id = "block:t5", session_id = "session:s5" }, {})
  io.open = saved_open
  assert_eq(split_calls[1].layout.options.command[1], "/custom/.amber/bin/rex-composer", "Amber-built binary")
end

-- A directory or an empty file named like the binary is not the binary.
do
  local scratch = os.getenv("TMPDIR")
  if not scratch or scratch == "" then scratch = os.getenv("HOME") .. "/.cache/rex-composer/tmp" end
  local root = scratch .. "/lua-unit-" .. tostring(os.time()) .. "-" .. tostring(math.random(1e6))
  local made = os.execute("mkdir -p '" .. root .. "/first/rex-composer' '" .. root .. "/second' '" .. root .. "/third'")
  assert(made == 0 or made == true, "cannot create " .. root)
  assert(io.open(root .. "/second/rex-composer", "w")):close()
  local real = assert(io.open(root .. "/third/rex-composer", "w"))
  real:write("#!/bin/sh\n")
  real:close()
  local env = { path = root .. "/first:" .. root .. "/second:" .. root .. "/third",
    home = "/nonexistent", amber_prefix = "", xdg_data_home = "" }
  local found = M.resolve_binary("rex-composer", env)
  env.path = root .. "/first"
  local unfound = M.resolve_binary("rex-composer", env)
  os.execute("rm -rf '" .. root .. "'")
  assert_eq(found, root .. "/third/rex-composer", "a directory and an empty file on PATH are skipped")
  assert_eq(unfound, "rex-composer", "a directory alone leaves the bare name")
end

-- A probe that fails without stderr still says why.
do
  local function failure(reply, err)
    exec_handler = function() return reply, err end
    M.setup({ bin = "/opt/bin/rex-composer" })
    local ok, message = pcall(registered_actions.composer_open.run,
      { block_id = "block:b", session_id = "session:b" }, {})
    assert(not ok, "a failed probe must stop the action")
    return message
  end
  split_calls, layer_calls = {}, {}
  assert_eq(failure({ ok = false, code = -1, signal = "SIGTERM", stderr = "", timed_out = true }),
    "rex-composer binary not usable at /opt/bin/rex-composer: no answer to --version in 3 seconds (run `mise run install`)",
    "timed-out probe")
  assert_eq(failure({ ok = false, code = -1, signal = "SIGKILL", stderr = "" }),
    "rex-composer binary not usable at /opt/bin/rex-composer: killed by SIGKILL (run `mise run install`)",
    "signalled probe")
  assert_eq(failure({ ok = false, code = 3, stderr = "" }),
    "rex-composer binary not usable at /opt/bin/rex-composer: exit code 3 (run `mise run install`)",
    "silent failing probe")
  assert_eq(failure({ ok = false, code = 3, stderr = "boom\n" }),
    "rex-composer binary not usable at /opt/bin/rex-composer: boom (run `mise run install`)",
    "stderr is trimmed")
  assert_eq(failure(nil, "fork/exec: no such file"),
    "rex-composer binary not usable at /opt/bin/rex-composer: fork/exec: no such file (run `mise run install`)",
    "exec error")
  exec_handler = function() return { ok = false, code = -1, stderr = "", timed_out = true } end
  M.setup({ renderer = "pixel", bin = "/opt/bin/rex-composer-pixel" })
  local ok, pixel = pcall(registered_actions.composer_open.run, { block_id = "block:b", session_id = "session:b" }, {})
  assert(not ok and pixel:find("rex-composer-pixel: no answer to --version in 3 seconds", 1, true), tostring(pixel))
  assert_eq(#split_calls + #layer_calls, 0, "no pane opens after a failed probe")
  exec_handler = function() return { ok = true } end
end

-- init.lua loads lua/rex_composer.lua via REX_COMPOSER_DIR when debug.getinfo has no directory and ./lua/rex_composer.lua is absent
do
  local saved_loaded = package.loaded.rex_composer
  local saved_path = package.path
  local saved_getinfo = debug.getinfo
  local saved_getenv = os.getenv
  local saved_open = io.open
  local saved_dofile = dofile
  local loaded_path = nil

  package.loaded.rex_composer = nil
  package.path = ""
  debug.getinfo = function()
    return { source = "@init.lua" }
  end
  os.getenv = function(name)
    if name == "REX_COMPOSER_DIR" then return "/custom/rex-composer" end
    return saved_getenv(name)
  end
  io.open = function(path, mode)
    if path == "/custom/rex-composer/lua/rex_composer.lua" then
      return { close = function() end }
    end
    if path == "./lua/rex_composer.lua" then
      return nil
    end
    return saved_open(path, mode)
  end
  dofile = function(path)
    loaded_path = path
    return saved_loaded
  end

  local ok_init, err_init = pcall(saved_dofile, "init.lua")
  package.loaded.rex_composer = saved_loaded
  package.path = saved_path
  debug.getinfo = saved_getinfo
  os.getenv = saved_getenv
  io.open = saved_open
  dofile = saved_dofile

  assert(ok_init, "init.lua should resolve via REX_COMPOSER_DIR: " .. tostring(err_init))
  assert_eq(loaded_path, "/custom/rex-composer/lua/rex_composer.lua", "REX_COMPOSER_DIR wins over ./lua/rex_composer.lua")
end

-- M.resolve_binary deduplicates repeated PATH/fallback dirs and M.setup skips eager probing.
do
  local seen_counts = {}
  local resolved = M.resolve_binary("rex-composer", {
    path = "/usr/local/bin:/usr/local/bin/:/home/u/.local/bin",
    home = "/home/u",
    xdg_data_home = "/home/u/.local/share",
    amber_prefix = "/home/u/.local/share/rex/plugins/.amber",
    exists = function(p)
      seen_counts[p] = (seen_counts[p] or 0) + 1
      return false
    end,
  })
  assert_eq(resolved, "rex-composer", "unresolved bare binary returns itself")
  for path, count in pairs(seen_counts) do
    assert_eq(count, 1, "duplicate probe for " .. path)
  end

  local saved_open = io.open
  local setup_opens = 0
  io.open = function(path, mode)
    setup_opens = setup_opens + 1
    return saved_open(path, mode)
  end
  M.setup({})
  io.open = saved_open
  assert_eq(setup_opens, 0, "M.setup should not probe the filesystem eagerly before the action runs")
end

print("All lua_unit.lua tests passed!")
