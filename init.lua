-- Entrypoint for rex-composer.
--
--   rex config check init.lua
--   rex do init.lua --action composer_open        (in a pane: opens the composer)
--
-- The binary is taken from $REX_COMPOSER_BIN, else ~/.local/bin/rex-composer.
--
-- In your own config, install the binary (`mise run install`), put
-- lua/rex_composer.lua beside your init.lua, and call setup{} there:
--
--   require("rex_composer").setup{ key = "ctrl+alt+e" }
--
local function file_exists(path)
  local f = io.open(path, "r")
  if f then
    f:close()
    return true
  end
  return false
end

local function resolve_module_path()
  local candidates = {}
  local explicit = os.getenv("REX_COMPOSER_DIR")
  if explicit and explicit ~= "" then
    candidates[#candidates + 1] = explicit .. "/lua/rex_composer.lua"
  end
  local info = debug and debug.getinfo and debug.getinfo(1, "S")
  local src = info and info.source
  local dir = src and src:match("^@?(.*)/[^/]*$")
  if dir and dir ~= "" then
    candidates[#candidates + 1] = dir .. "/lua/rex_composer.lua"
  end
  candidates[#candidates + 1] = "./lua/rex_composer.lua"
  local home = os.getenv("HOME")
  local xdg_data = os.getenv("XDG_DATA_HOME") or (home and (home .. "/.local/share"))
  if xdg_data and xdg_data ~= "" then
    candidates[#candidates + 1] = xdg_data .. "/rex-plugins/rex-composer/lua/rex_composer.lua"
  end
  local rex_cfg = os.getenv("REX_CONFIG_DIR")
  if not rex_cfg or rex_cfg == "" then
    local xdg_cfg = os.getenv("XDG_CONFIG_HOME") or (home and (home .. "/.config"))
    if xdg_cfg and xdg_cfg ~= "" then
      rex_cfg = xdg_cfg .. "/rex"
    end
  end
  if rex_cfg and rex_cfg ~= "" then
    candidates[#candidates + 1] = rex_cfg .. "/plugins/rex-composer/lua/rex_composer.lua"
  end
  for _, path in ipairs(candidates) do
    if file_exists(path) then
      return path
    end
  end
  error("rex-composer: could not locate lua/rex_composer.lua (tried: " .. table.concat(candidates, ", ") .. ")", 0)
end

-- When loaded directly (as above) this file finds the module next to itself or in standard plugin dirs.
local ok, mod = pcall(require, "rex_composer")
if not ok then
  mod = dofile(resolve_module_path())
end
-- No return value: `rex do` tries to print it, and the module holds functions.
mod.setup{ bin = os.getenv("REX_COMPOSER_BIN") }
