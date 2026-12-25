-- Control bridge only. All PC glyphs are rendered by the native GPU compositor.
local mp = require 'mp'
local utils = require 'mp.utils'
local path = os.getenv('RIFE_DANMAKU')
if not path or path == '' then return end
local control, revision, override, failed = {}, nil, nil, nil
local function read(filename)
    local file = filename and io.open(filename, 'rb')
    if not file then return end
    local value = utils.parse_json(file:read('*a'))
    file:close()
    return value
end
local function enabled()
    if override ~= nil then return override end
    return (control.settings or {}).enabled ~= false
end
local function status()
    local native = mp.get_property_native('user-data/rife-danmaku-native') or {}
    mp.set_property_native('user-data/rife-danmaku', {
        state=failed and 'error' or control.state or 'loading',
        message=failed or control.message or '', source=control.source or '',
        count=control.count or 0, scheduled=control.scheduled or 0,
        active=native.active or 0, enabled=enabled(), renderer='dcomp-d2d',
        fps=native.fps or 0, ready=mp.get_property_native('user-data/rife-pc-danmaku-alive') == true,
    })
end
local function poll()
    local next_control = read(path)
    if next_control and next_control.revision ~= revision then
        control, revision, override = next_control, next_control.revision, nil
        mp.set_property_native('user-data/rife-danmaku-enabled', nil)
        mp.set_property_native('user-data/rife-danmaku-context', {
            path=path, session=control.session_id, revision=revision,
        })
    end
    status()
end
local function toggle()
    if not control.session_id then return end
    override = not enabled()
    -- Apply immediately in the compositor; persist through the existing server.
    mp.set_property_native('user-data/rife-danmaku-enabled', override)
    local file = io.open(path:gsub('%.json$', '.request.json'), 'wb')
    if file then
        file:write(utils.format_json({session_id=control.session_id, settings={enabled=override}}))
        file:close()
    end
    status()
    mp.osd_message(override and '弹幕：开' or '弹幕：关')
end
mp.register_script_message('rife-set-context', function(next_path)
    path, control, revision, override = next_path, {}, nil, nil
    mp.set_property_native('user-data/rife-danmaku-context', nil)
    mp.set_property_native('user-data/rife-danmaku-enabled', nil)
    poll()
end)
mp.register_script_message('rife-native-failed', function(reason)
    failed = tostring(reason)
    mp.set_property_native('user-data/rife-pc-danmaku-alive', false)
    mp.msg.error('Native danmaku renderer failed: ' .. failed)
    mp.osd_message('原生弹幕渲染失败：' .. failed, 8)
    status()
end)
mp.add_key_binding('d', 'toggle-danmaku', toggle)
mp.register_script_message('rife-danmaku-toggle', toggle)
mp.register_event('file-loaded', function() revision = nil; poll() end)
mp.add_periodic_timer(.5, poll)
poll()