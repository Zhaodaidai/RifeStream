-- Control-only bridge: GPU rendering and the high-resolution clock live outside Lua.
local mp = require 'mp'
local utils = require 'mp.utils'
local path = os.getenv('RIFE_DANMAKU')
local context_key, current, override
local timer
local function read(filename)
    local f = filename and io.open(filename, 'rb'); if not f then return nil end
    local value = utils.parse_json(f:read('*a')); f:close(); return value
end
local function poll()
    local control = read(path)
    if not control then return end
    current = control
    local key = path .. ':' .. tostring(control.revision)
    if key ~= context_key then
        context_key = key
        override = nil
        mp.set_property_native('user-data/rife-danmaku-context', {
            path=path, session=control.session_id, revision=control.revision,
        })
    end
end
local function fallback(reason)
    if _G.RIFE_DANMAKU_FALLBACK then return end
    if timer then timer:kill() end
    mp.msg.warn('PC GPU danmaku fallback: ' .. tostring(reason))
    _G.RIFE_DANMAKU_FALLBACK = true
    mp.set_property_native('user-data/rife-danmaku-context', nil)
    _G.RIFE_DANMAKU_PATH = path
    dofile(os.getenv('RIFE_PC_DANMAKU_DIR') .. '/danmaku.lua')
end
mp.register_script_message('rife-native-failed', fallback)
mp.register_script_message('rife-set-context', function(next_path)
    path, current, context_key, override = next_path, nil, nil, nil
    mp.set_property_native('user-data/rife-danmaku-context', nil)
    poll()
end)
local function toggle()
    if not current then return end
    local enabled = override
    if enabled == nil then enabled = current.settings.enabled ~= false end
    override = not enabled
    local file = io.open(path:gsub('%.json$', '.request.json'), 'wb')
    if file then
        file:write(utils.format_json({session_id=current.session_id, settings={enabled=override}}));file:close()
    end
    mp.osd_message(override and '弹幕：开' or '弹幕：关')
end
mp.add_key_binding('d', 'toggle-danmaku', toggle)
mp.register_script_message('rife-danmaku-toggle', toggle)
mp.register_event('file-loaded', poll)
timer = mp.add_periodic_timer(.5, poll)
mp.add_timeout(8, function()
    if not mp.get_property_native('user-data/rife-pc-danmaku-alive') then fallback('renderer did not start') end
end)
poll()
