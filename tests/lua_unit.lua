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
      "--transparent",
    },
    "M.pixel_command default"
  )

  opts.enter = false
  opts.transparent = false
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
      "--no-history",
      "--history-file", "/tmp/hist.jsonl",
    },
    "M.pixel_command with no-enter, no-transparent, history"
  )
end

-- 3. Mock rex global for M.setup and composer_open action tests
local registered_actions = {}
local split_calls = {}
local exec_handler = function() return { ok = true } end
local process_reply = { foreground = { name = "zsh", argv0 = "zsh" } }

_G.rex = {
  action = function(spec)
    registered_actions[spec.name] = spec
  end,
  bind = function() end,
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
  session = {
    new_split = function(spec)
      split_calls[#split_calls + 1] = spec
      return { ok = true }, nil
    end,
  },
}

-- Validation in setup
assert_throws(function() M.setup({ renderer = "bogus" }) end, "invalid renderer", "invalid renderer")
assert_throws(function() M.setup({ transparent = "yes" }) end, "transparent must be a boolean", "invalid transparent")

-- renderer = "tui"
do
  split_calls = {}
  exec_handler = function(cmd)
    if cmd[1]:match("rex%-composer$") and cmd[2] == "--version" then
      return { ok = true }
    end
    return nil, "unexpected exec"
  end
  M.setup({ renderer = "tui", bin = "/opt/bin/rex-composer" })
  registered_actions.composer_open.run({ block_id = "block:t1", session_id = "session:s1" }, {})
  assert_eq(#split_calls, 1, "tui split count")
  assert_eq(split_calls[1].layout.options.command[1], "/opt/bin/rex-composer", "tui bin")
end

-- renderer = "pixel"
do
  split_calls = {}
  exec_handler = function(cmd)
    if cmd[1]:match("rex%-composer%-pixel$") and cmd[2] == "--version" then
      return { ok = true }
    end
    return nil, "not found"
  end
  M.setup({ renderer = "pixel", bin = "/opt/bin/rex-composer-pixel", transparent = true })
  registered_actions.composer_open.run({ block_id = "block:t2", session_id = "session:s2" }, {})
  assert_eq(#split_calls, 1, "pixel split count")
  assert_eq(split_calls[1].layout.options.command[1], "/opt/bin/rex-composer-pixel", "pixel bin")
  assert_eq(split_calls[1].layout.options.command[2], "open", "pixel subcommand")
end

-- renderer = "auto" falls back to tui when pixel probe fails
do
  split_calls = {}
  exec_handler = function(cmd)
    if cmd[1]:match("rex%-composer%-pixel") then
      return { ok = false, stderr = "missing" }
    end
    return { ok = true }
  end
  M.setup({ renderer = "auto" })
  registered_actions.composer_open.run({ block_id = "block:t3", session_id = "session:s3" }, {})
  assert_eq(#split_calls, 1, "auto fallback split count")
  assert_eq(split_calls[1].layout.options.command[1]:match("rex%-composer$"), "rex-composer", "auto fallback to tui")
end

-- renderer = "auto" uses bin ending with -pixel when available
do
  split_calls = {}
  exec_handler = function(cmd)
    return { ok = true }
  end
  M.setup({ renderer = "auto", bin = "/custom/rex-composer-pixel" })
  registered_actions.composer_open.run({ block_id = "block:t4", session_id = "session:s4" }, {})
  assert_eq(split_calls[1].layout.options.command[1], "/custom/rex-composer-pixel", "auto uses -pixel bin")
  assert_eq(split_calls[1].layout.options.command[2], "open", "auto uses open subcommand")
end

-- Guard against rex-composer-pixel in active composer check
do
  process_reply = { foreground = { name = "rex-composer-pixel", argv0 = "rex-composer-pixel" } }
  M.setup({ renderer = "pixel" })
  assert_throws(function()
    registered_actions.composer_open.run({ block_id = "block:t5", session_id = "session:s5" }, {})
  end, "already a composer", "guard rejects rex-composer-pixel")
  process_reply = { foreground = { name = "zsh", argv0 = "zsh" } }
end

print("All lua_unit.lua tests passed!")
