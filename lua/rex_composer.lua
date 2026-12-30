-- rex-composer: open a multi-line composer in a split next to the focused pane.
--
-- The Lua side stays tiny on purpose: it registers one action that splits the
-- pane and starts the Rust sidecar, passing it the block it came from. Editing,
-- history and sending all live in the sidecar (see docs/DESIGN.md).
--
-- Docs used (https://www.superlogical.com/rex/docs/):
--   customize/actions.md       rex.action, args schema, ctx fields, 30 s limit
--   customize/keyboard-shortcuts.md  rex.bind (a key-bound function gets 5 s)
--   reference/lua.md           rex.exec, rex.layout.block, rex.session.new_split

local M = {}

local TERMINAL = "com.superlogical.terminal.shell" -- reference/lua.md, "rex.layout"

local defaults = {
  action = "composer_open", -- action names: lowercase letters, digits, underscores
  bin = nil,                -- path of the rex-composer (or rex-composer-pixel) binary
  renderer = "tui",         -- "tui", "pixel", or "auto"
  placement = "auto",       -- "auto", "panel", or "split"
  panel_bounds = { 0.12, 0.56, 0.76, 0.36 }, -- normalized { x, y, w, h } for floating panel
  transparent = true,       -- enable transparent PixelGUI WebView window
  theme = nil,              -- optional PixelGUI theme preset name
  key = nil,                -- optional key to bind, e.g. "ctrl+alt+e"
  ratio = 0.75,             -- share of the space the original pane keeps
  after = "close",          -- "close" or "stay"
  confirm = "auto",         -- "auto", "always" or "never"
  enter = true,             -- false: plain Enter only pastes
  enter_delay_ms = 80,
  agents = {},              -- extra process names to treat as agents
  ledger_dir = nil,
  history_file = nil,
  no_history = false,       -- true: never write the composer's own history
  shell_history = nil,      -- shell history files to search instead of the defaults; {} for none
  no_shell_history = false, -- true: never read shell history files
  mouse = true,             -- false: leave mouse capture off (terminal-native selection)
  wrap = true,              -- false: long lines scroll sideways instead of wrapping
  editor = "auto",          -- "auto", "builtin", "edit", "msedit", "micro", "fresh", or custom command
}

local function expand_home(path, home)
  if type(path) ~= "string" then return path end
  home = home or (os.getenv and os.getenv("HOME"))
  if home and path:sub(1, 2) == "~/" then return home .. path:sub(2) end
  return path
end

local function default_exists(path)
  local f = io.open(path, "rb")
  if f then
    -- io.open also opens a directory; only a file gives up a byte.
    local readable = f:read(1) ~= nil
    f:close()
    return readable
  end
  return false
end

-- Resolve a bare binary name (e.g. "rex-composer") under minimal launchd/systemd
-- PATH (/usr/bin:/bin). Checks PATH first, then standard user/package bin dirs.
function M.resolve_binary(bin, env)
  if type(bin) ~= "string" or bin == "" then return bin end
  env = env or {}
  local home = env.home
  if home == nil then home = os.getenv and os.getenv("HOME") end
  local expanded = expand_home(bin, home)
  if expanded:find("/", 1, true) then return expanded end

  local exists = env.exists or default_exists
  local seen = {}
  local function probe_dir(dir)
    if type(dir) ~= "string" or dir == "" then return nil end
    local clean = dir:gsub("/+$", "")
    local candidate = clean .. "/" .. expanded
    if seen[candidate] then return nil end
    seen[candidate] = true
    if exists(candidate) then return candidate end
    return nil
  end

  local path_env = env.path
  if path_env == nil then path_env = (os.getenv and os.getenv("PATH")) or "" end
  for dir in path_env:gmatch("[^:]+") do
    local hit = probe_dir(dir)
    if hit then return hit end
  end

  local fallbacks = {}
  if type(env.prefix) == "string" and env.prefix ~= "" then
    fallbacks[#fallbacks + 1] = env.prefix .. "/bin"
  end
  local amber_prefix = env.amber_prefix
  if amber_prefix == nil then amber_prefix = os.getenv and os.getenv("AMBER_PREFIX") end
  if type(amber_prefix) == "string" and amber_prefix ~= "" then
    fallbacks[#fallbacks + 1] = amber_prefix .. "/bin"
  end
  local xdg_data_home = env.xdg_data_home
  if xdg_data_home == nil then xdg_data_home = os.getenv and os.getenv("XDG_DATA_HOME") end
  if type(xdg_data_home) == "string" and xdg_data_home ~= "" then
    fallbacks[#fallbacks + 1] = xdg_data_home .. "/rex/plugins/.amber/bin"
  end
  if home and home ~= "" then
    fallbacks[#fallbacks + 1] = home .. "/.local/share/rex/plugins/.amber/bin"
    fallbacks[#fallbacks + 1] = home .. "/.local/bin"
    fallbacks[#fallbacks + 1] = home .. "/.bun/bin"
    fallbacks[#fallbacks + 1] = home .. "/.cargo/bin"
  end
  fallbacks[#fallbacks + 1] = "/opt/homebrew/bin"
  fallbacks[#fallbacks + 1] = "/usr/local/bin"
  for _, dir in ipairs(fallbacks) do
    local hit = probe_dir(dir)
    if hit then return hit end
  end
  return expanded
end

-- tostring writes 1e14 and up as "1e+14", which the sidecar's integer flag refuses.
local function delay_arg(ms)
  return string.format("%d", ms)
end

-- Command line for the sidecar. Pure, so it can be checked without a server.
function M.command(o, ctx)
  local cmd = { o.bin, "--target", ctx.block_id, "--session", ctx.session_id,
    "--after", o.after, "--confirm", o.confirm,
    "--enter-delay-ms", delay_arg(o.enter_delay_ms) }
  if not o.enter then cmd[#cmd + 1] = "--no-enter" end
  for _, a in ipairs(o.agents) do cmd[#cmd + 1] = "--agent"; cmd[#cmd + 1] = a end
  if o.ledger_dir and o.ledger_dir ~= "" then cmd[#cmd + 1] = "--ledger-dir"; cmd[#cmd + 1] = expand_home(o.ledger_dir) end
  if o.no_history then cmd[#cmd + 1] = "--no-history" end
  -- An empty list has no flag of its own; without one the sidecar would read the
  -- default files, the opposite of what was asked.
  if o.no_shell_history or (o.shell_history and #o.shell_history == 0) then
    cmd[#cmd + 1] = "--no-shell-history"
  else
    for _, path in ipairs(o.shell_history or {}) do
      cmd[#cmd + 1] = "--shell-history"
      cmd[#cmd + 1] = expand_home(path)
    end
  end
  if o.mouse == false then cmd[#cmd + 1] = "--no-mouse" end
  if o.wrap == false then cmd[#cmd + 1] = "--no-wrap" end
  if o.history_file and o.history_file ~= "" then cmd[#cmd + 1] = "--history-file"; cmd[#cmd + 1] = expand_home(o.history_file) end
  if o.editor and o.editor ~= "" then
    local ed = expand_home(o.editor)
    if ed ~= "auto" and ed ~= "builtin" and not ed:find("%s") and not ed:find("/", 1, true) then
      ed = M.resolve_binary(ed)
    end
    cmd[#cmd + 1] = "--editor"
    cmd[#cmd + 1] = ed
  end
  return cmd
end

-- Command line for the PixelGUI host. Pure, so it can be checked without a server.
function M.pixel_command(o, ctx, pixel_bin)
  local cmd = {
    pixel_bin,
    "open",
    "--target",
    ctx.block_id,
    "--session",
    ctx.session_id,
    "--after",
    o.after,
    "--confirm",
    o.confirm,
    "--enter-delay-ms",
    delay_arg(o.enter_delay_ms),
  }
  if not o.enter then cmd[#cmd + 1] = "--no-enter" end
  for _, a in ipairs(o.agents) do cmd[#cmd + 1] = "--agent"; cmd[#cmd + 1] = a end
  if o.transparent then cmd[#cmd + 1] = "--transparent" end
  if o.theme and o.theme ~= "" then
    cmd[#cmd + 1] = "--theme"
    cmd[#cmd + 1] = o.theme
  end
  if o.no_history then cmd[#cmd + 1] = "--no-history" end
  if o.history_file and o.history_file ~= "" then
    cmd[#cmd + 1] = "--history-file"
    cmd[#cmd + 1] = expand_home(o.history_file)
  end
  return cmd
end

local function sanitize_block_id(block_id)
  return (block_id:gsub("[^%w%-_]", "_"))
end

local function active_marker_dirs(history_file)
  local dirs = {}
  local seen = {}
  local function add(dir)
    if not seen[dir] then
      seen[dir] = true
      dirs[#dirs + 1] = dir
    end
  end
  if type(history_file) == "string" and history_file ~= "" then
    local expanded = expand_home(history_file)
    -- "/hist.jsonl" has the parent "" here, which is "/" to the sidecar.
    local parent = expanded:match("^(.*)/[^/]+$")
    add((parent or ".") .. "/active")
    return dirs
  end
  local xdg = os.getenv and os.getenv("XDG_DATA_HOME")
  if type(xdg) == "string" and xdg ~= "" then
    add(xdg:gsub("/+$", "") .. "/rex-composer/active")
  end
  local home = os.getenv and os.getenv("HOME")
  if type(home) == "string" and home ~= "" then
    local clean_home = home:gsub("/+$", "")
    add(clean_home .. "/Library/Application Support/rex-composer/active")
    add(clean_home .. "/.local/share/rex-composer/active")
  end
  return dirs
end

local function is_active_composer_block(block_id, history_file)
  local name = sanitize_block_id(block_id)
  local checked_pids = {}
  for _, dir in ipairs(active_marker_dirs(history_file)) do
    local f = io.open(dir .. "/" .. name, "rb")
    if f then
      local raw = f:read("*a") or ""
      f:close()
      local pid = raw:match("^%s*(%d+)%s*$")
      -- 0 would signal the whole process group, and anything past pid_t is no
      -- process; the sidecar ignores both too.
      local n = pid and tonumber(pid)
      if n and n >= 1 and n <= 2147483647 then
        pid = string.format("%d", n)
        if not checked_pids[pid] then
          checked_pids[pid] = true
          local res = rex.exec({ "/bin/kill", "-0", pid }, { timeout = 2 })
          if res and res.ok then return true end
        end
      end
    end
  end
  return false
end

local function validate_renderer(renderer)
  if renderer ~= "tui" and renderer ~= "pixel" and renderer ~= "auto" then
    error("composer_open: invalid renderer=" .. tostring(renderer) .. " (expected 'tui', 'pixel', or 'auto')", 0)
  end
end

local function validate_placement(placement)
  if placement ~= "auto" and placement ~= "panel" and placement ~= "split" then
    error("composer_open: invalid placement=" .. tostring(placement) .. " (expected 'auto', 'panel', or 'split')", 0)
  end
end

local function validate_panel_bounds(bounds)
  if type(bounds) ~= "table" or #bounds ~= 4 then
    error("composer_open: panel_bounds must be a 4-element array { x, y, w, h }", 0)
  end
  for i = 1, 4 do
    local v = bounds[i]
    -- Written so that NaN, which fails every comparison, is refused too.
    if type(v) ~= "number" or not (v >= 0 and v <= 1) then
      error("composer_open: panel_bounds[" .. i .. "] must be a number between 0 and 1, got " .. tostring(v), 0)
    end
  end
  if bounds[3] <= 0 or bounds[4] <= 0 then
    error("composer_open: panel_bounds width and height must be > 0", 0)
  end
  -- Rex refuses a layer that leaves the window; the slack absorbs rounding.
  if bounds[1] + bounds[3] > 1 + 1e-9 or bounds[2] + bounds[4] > 1 + 1e-9 then
    error("composer_open: panel_bounds must fit in the window (x + w and y + h at most 1)", 0)
  end
end

local function validate_after(after)
  if after ~= "close" and after ~= "stay" then
    error("composer_open: invalid after=" .. tostring(after) .. " (expected 'close' or 'stay')", 0)
  end
end

local function validate_ratio(ratio)
  if type(ratio) ~= "number" or not (ratio > 0 and ratio < 1) then
    error("composer_open: ratio must be between 0 and 1, got " .. tostring(ratio), 0)
  end
end

-- ipairs and # skip named keys, so { aider = true } would count as an empty list.
local function is_list(t)
  local entries = 0
  for _ in pairs(t) do entries = entries + 1 end
  return entries == #t
end

local function validate_shell_history(files)
  if files == nil then return end
  if type(files) ~= "table" or not is_list(files) then
    error('composer_open: shell_history must be a list of paths, such as { "~/.zsh_history" }', 0)
  end
  for _, path in ipairs(files) do
    -- The sidecar skips a file it cannot find, so a path relative to whatever
    -- directory it starts in would silently search nothing.
    if type(path) ~= "string" or not (path:sub(1, 1) == "/" or path:sub(1, 2) == "~/") then
      error("composer_open: shell_history paths must start with / or ~/, got " .. tostring(path), 0)
    end
  end
end

-- "false" is a true value in Lua, so a quoted boolean would do the opposite of
-- what it says.
local function validate_types(o)
  for _, name in ipairs({ "transparent", "enter", "mouse", "wrap", "no_history", "no_shell_history" }) do
    if type(o[name]) ~= "boolean" then
      error("composer_open: " .. name .. " must be a boolean, got " .. type(o[name]), 0)
    end
  end
  for _, name in ipairs({ "bin", "theme", "key", "ledger_dir", "history_file" }) do
    if o[name] ~= nil and type(o[name]) ~= "string" then
      error("composer_open: " .. name .. " must be a string, got " .. type(o[name]), 0)
    end
  end
  if type(o.editor) ~= "string" or o.editor == "" then
    error("composer_open: editor must be a non-empty string", 0)
  end
end

local KNOWN = { bin = true, theme = true, key = true, ledger_dir = true, history_file = true, shell_history = true }
for name in pairs(defaults) do KNOWN[name] = true end

-- A warning, not an error: an error here would stop the rest of init.lua.
local function warn_unknown(opts)
  for name in pairs(opts) do
    if not KNOWN[name] then
      local message = "rex-composer: ignoring unknown option " .. tostring(name)
      if rex.log then rex.log("warn", message) end
      -- Rex 1.0.1 drops rex.log while it loads the config. The server's stderr
      -- is its log, and `rex config check` shows it too.
      if io.stderr then io.stderr:write(message .. "\n") end
    end
  end
end

-- Whether a process name or path is a composer. The whole file name must match,
-- so a tool that only lives in a rex-composer directory does not. Linux cuts
-- process names to 15 bytes, hence "rex-composer-pi".
local function is_composer_name(path)
  local name = path:match("([^/]*)$"):gsub("^%-", ""):gsub("%.exe$", "")
  return name == "rex-composer" or name == "rex-composer-pi" or name == "rex-composer-pixel"
end

-- The window that shows a block. A layer goes to the active window unless told
-- otherwise, and that need not be the one with the target in it.
local function window_of(session_id, block_id)
  local view, err = rex.session.view{ session_id = session_id }
  if not view then error(err or "rex-composer: cannot read the session", 0) end
  for _, window in ipairs(view.windows or {}) do
    for _, layer in ipairs(window.layers or {}) do
      for _, block in ipairs(layer.blocks or {}) do
        if block.block_id == block_id then return window.window_id end
      end
    end
  end
  error("composer_open: the target pane is not in a window", 0)
end

-- Where the plugin manager put binaries it built. Amber passes only the
-- checkout, <root>/<owner>/<repo>, and builds into <root>/.amber.
local function plugin_prefix(plugin)
  if type(plugin) ~= "table" then return nil end
  if plugin.prefix then return plugin.prefix end
  local root = type(plugin.dir) == "string" and plugin.dir:match("^(.*)/[^/]+/[^/]+/?$")
  return root and root .. "/.amber" or plugin.plugin_dir
end

local function validate_send_options(o)
  if o.confirm ~= "auto" and o.confirm ~= "always" and o.confirm ~= "never" then
    error("composer_open: invalid confirm=" .. tostring(o.confirm) .. " (expected 'auto', 'always', or 'never')", 0)
  end
  local delay = o.enter_delay_ms
  -- 2^53 is the last point where a double is still exact, and `%d` formats it.
  if type(delay) ~= "number" or delay < 0 or delay > 2 ^ 53 or delay % 1 ~= 0 then
    error("composer_open: enter_delay_ms must be a whole number of milliseconds, got " .. tostring(delay), 0)
  end
  if type(o.agents) ~= "table" then
    error("composer_open: agents must be a list of process names, got " .. type(o.agents), 0)
  end
  if not is_list(o.agents) then
    error('composer_open: agents must be a list of process names, such as { "aider" }', 0)
  end
  for _, a in ipairs(o.agents) do
    if type(a) ~= "string" then
      error("composer_open: agents must be a list of process names, got a " .. type(a), 0)
    end
    -- The sidecar would read a leading dash as one of its own flags and exit.
    if a == "" or a:sub(1, 1) == "-" then
      error("composer_open: agents must be process names, got " .. string.format("%q", a), 0)
    end
  end
end

local PROBE_TIMEOUT = 3 -- seconds; well under the 30 s action limit

-- Why a `--version` probe failed. A timeout or a signal leaves stderr empty.
local function probe_failure(probe, err)
  if err ~= nil then return tostring(err) end
  if type(probe) ~= "table" then return "it did not run" end
  local stderr = type(probe.stderr) == "string" and probe.stderr:gsub("%s+$", "") or ""
  if stderr ~= "" then return stderr end
  if probe.timed_out then return "no answer to --version in " .. PROBE_TIMEOUT .. " seconds" end
  if probe.signal then return "killed by " .. tostring(probe.signal) end
  return "exit code " .. tostring(probe.code)
end

-- The binary for a renderer. `bin` names one of the two programs, and each
-- rejects the other's arguments, so it only applies to the renderer it is for.
local function binary_for(renderer, raw_bin, prefix)
  local is_pixel = raw_bin ~= nil and raw_bin:match("%-pixel$") ~= nil
  local name = renderer == "pixel" and "rex-composer-pixel" or "rex-composer"
  if raw_bin and is_pixel == (renderer == "pixel") then
    name = raw_bin
  elseif prefix and default_exists(prefix .. "/bin/" .. name) then
    -- Built with this plugin, so it beats an older copy on PATH.
    return prefix .. "/bin/" .. name
  end
  return M.resolve_binary(name, { prefix = prefix })
end

-- Pure placement resolver: "panel" when placement=="panel" or ("auto" with PixelGUI), else "split".
function M.resolve_placement(o, use_pixel)
  local placement = o and o.placement or "auto"
  if placement == "panel" then return "panel" end
  if placement == "auto" and use_pixel then return "panel" end
  return "split"
end

function M.setup(opts, plugin)
  if opts ~= nil and type(opts) ~= "table" then
    error("composer_open: setup takes a table of options, got " .. type(opts), 0)
  end
  local o = {}
  for k, v in pairs(defaults) do o[k] = v end
  for k, v in pairs(opts or {}) do o[k] = v end
  validate_renderer(o.renderer)
  validate_placement(o.placement)
  validate_panel_bounds(o.panel_bounds)
  validate_send_options(o)
  validate_types(o)
  validate_shell_history(o.shell_history)
  validate_after(o.after)
  validate_ratio(o.ratio)
  warn_unknown(opts or {})
  local prefix = plugin_prefix(plugin)
  local raw_bin = (type(o.bin) == "string" and o.bin ~= "") and o.bin or nil

  rex.action{ -- customize/actions.md, "Defining an Action"
    name = o.action,
    title = "Open Composer",
    description = "Compose multi-line text in a split and send it to this pane",
    category = "Composer",
    keywords = "composer prompt editor multiline agent",
    -- Declared so a typo on the CLI is rejected (customize/actions.md, "Arguments").
    args = { ratio = "number?", after = "string?", editor = "string?", renderer = "string?", placement = "string?", theme = "string?" },
    run = function(ctx, args)
      -- ctx.session_id and ctx.block_id are documented ctx fields.
      if not ctx.block_id or not ctx.session_id then
        error("composer needs a pane to write to; run it from a pane", 0)
      end
      -- Running the action inside a composer would aim the new composer at the
      -- old one. Ask the target what runs in it; if the call fails, the sidecar
      -- makes the same check itself and refuses.
      -- rex.block.call: reference/lua.md. It fills in ctx.block_id, also when the
      -- focus is elsewhere (tests/workflow-e2e.py).
      local ok, proc = pcall(rex.block.call, "com.superlogical.terminal", "process", {})
      if ok and type(proc) == "table" then
        for _, p in ipairs({ proc.foreground or {}, proc.child or {} }) do
          for _, f in ipairs({ p.name or "", p.argv0 or "" }) do
            if is_composer_name(f) then
              error("this pane is already a composer; run the action from the pane you want to type into", 0)
            end
          end
        end
      end
      if is_active_composer_block(ctx.block_id, o.history_file) then
        error("this pane is already a composer; run the action from the pane you want to type into", 0)
      end

      local run_opts = {}
      for k, v in pairs(o) do run_opts[k] = v end
      run_opts.after = args.after or o.after
      validate_after(run_opts.after)
      local ratio = args.ratio or o.ratio
      validate_ratio(ratio)
      run_opts.editor = args.editor or o.editor
      if type(run_opts.editor) ~= "string" or run_opts.editor == "" then
        error("composer_open: editor must be a non-empty string", 0)
      end
      run_opts.renderer = args.renderer or o.renderer
      validate_renderer(run_opts.renderer)
      run_opts.placement = args.placement or o.placement
      validate_placement(run_opts.placement)
      run_opts.theme = args.theme or o.theme
      if run_opts.theme ~= nil and type(run_opts.theme) ~= "string" then
        error("composer_open: theme must be a string, got " .. type(run_opts.theme), 0)
      end

      local command
      local use_pixel = false
      if run_opts.renderer == "pixel" then
        local pixel_bin = binary_for("pixel", raw_bin, prefix)
        local probe, perr = rex.exec({ pixel_bin, "--version" }, { timeout = PROBE_TIMEOUT })
        if probe == nil or not probe.ok then
          error("rex-composer-pixel binary not usable at " .. pixel_bin .. ": " ..
            probe_failure(probe, perr) .. " (install rex-composer-pixel)", 0)
        end
        use_pixel = true
        command = M.pixel_command(run_opts, ctx, pixel_bin)
      elseif run_opts.renderer == "auto" then
        local pixel_bin = binary_for("pixel", raw_bin, prefix)
        local probe = rex.exec({ pixel_bin, "--version" }, { timeout = PROBE_TIMEOUT })
        if probe ~= nil and probe.ok then
          use_pixel = true
          command = M.pixel_command(run_opts, ctx, pixel_bin)
        else
          local tui_bin = binary_for("tui", raw_bin, prefix)
          local tprobe, tperr = rex.exec({ tui_bin, "--version" }, { timeout = PROBE_TIMEOUT })
          if tprobe == nil or not tprobe.ok then
            error("rex-composer binary not usable at " .. tui_bin .. ": " ..
              probe_failure(tprobe, tperr) .. " (run `mise run install`)", 0)
          end
          run_opts.bin = tui_bin
          command = M.command(run_opts, ctx)
        end
      else
        local tui_bin = binary_for("tui", raw_bin, prefix)
        -- Fail with a readable message instead of a split that closes at once.
        -- rex.exec: reference/lua.md. Bounded well under the 30 s action limit.
        local probe, perr = rex.exec({ tui_bin, "--version" }, { timeout = PROBE_TIMEOUT })
        if probe == nil or not probe.ok then
          error("rex-composer binary not usable at " .. tui_bin .. ": " ..
            probe_failure(probe, perr) .. " (run `mise run install`)", 0)
        end
        run_opts.bin = tui_bin
        command = M.command(run_opts, ctx)
      end

      -- rex.session.new_layer / new_split: reference/lua.md. focus = true because
      -- the composer must receive the keyboard; prototyping showed focus = false
      -- leaves it unusable.
      local block_layout = rex.layout.block{ -- reference/lua.md, "rex.layout"
        flavor = TERMINAL,
        options = { shell = "none", command = command },
      }
      local result, err
      if M.resolve_placement(run_opts, use_pixel) == "panel" then
        result, err = rex.session.new_layer{
          session_id = ctx.session_id,
          window_id = window_of(ctx.session_id, ctx.block_id),
          bounds = run_opts.panel_bounds,
          focus = true,
          layout = block_layout,
        }
      else
        result, err = rex.session.new_split{
          anchor_id = ctx.block_id,
          direction = "vertical", -- one above the other
          side = "after",         -- composer goes below the origin
          ratio = ratio,
          focus = true,
          layout = block_layout,
        }
      end
      if err ~= nil then error(err, 0) end
      return result
    end,
  }

  if o.key then rex.bind(o.key, o.action) end -- customize/keyboard-shortcuts.md
  return M
end

return M
