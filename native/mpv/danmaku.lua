-- Native ASS animation: libass evaluates movement on every video output frame.
-- Architecture reference: github.com/Cryspia/mpv-dandanplay-danmaku.
-- Lua only loads tracks, synchronizes settings and reports status.
local mp = require 'mp'
local utils = require 'mp.utils'
local path = os.getenv('DISTILDRBA_DANMAKU')
if not path or path == '' then return end
local control, settings, entries = {}, {}, {}
local revision, data_revision, track_id = nil, nil, nil
local loaded, override = false, nil
local previous_secondary = nil
local previous_options = {}
local request_path = path:gsub('%.json$', '.request.json')

local function read_json(filename)
    if not filename then return nil end
    local file = io.open(filename, 'rb')
    if not file then return nil end
    local text = file:read('*a')
    file:close()
    return utils.parse_json(text)
end
local function enabled()
    if override ~= nil then return override end
    return settings.enabled == true
end
local function owns_secondary()
    return track_id and mp.get_property_number('secondary-sid') == track_id
end
local function restore_secondary()
    if owns_secondary() then
        mp.set_property_native('secondary-sid', previous_secondary or false)
        for name, value in pairs(previous_options) do mp.set_property_native(name, value) end
    end
    previous_options, previous_secondary = {}, nil
end
local function apply_visibility()
    if not track_id then return end
    if not enabled() then restore_secondary(); return end
    if not owns_secondary() then
        previous_secondary = mp.get_property_native('secondary-sid')
        for _, name in ipairs({'secondary-sub-ass-override', 'secondary-sub-pos',
                              'secondary-sub-delay', 'secondary-sub-visibility'}) do
            previous_options[name] = mp.get_property_native(name)
        end
    end
    -- Secondary subtitles default to stripping ASS animations in MPV.
    mp.set_property('secondary-sub-ass-override', 'no')
    mp.set_property_number('secondary-sub-pos', 0)
    mp.set_property_number('secondary-sub-delay', settings.delay or 0)
    mp.set_property_bool('secondary-sub-visibility', true)
    mp.set_property_number('secondary-sid', track_id)
end
local function unload()
    restore_secondary()
    if track_id then mp.commandv('sub-remove', track_id) end
    track_id, data_revision = nil, nil
end
local function status()
    local position = mp.get_property_number('time-pos')
    local active = 0
    if position and enabled() and owns_secondary() then
        local time = position - (settings.delay or 0)
        local low, high = 1, #entries + 1
        while low < high do
            local mid = math.floor((low + high) / 2)
            if entries[mid].time < time - 16 then low = mid + 1 else high = mid end
        end
        for i = low, #entries do
            if entries[i].time > time then break end
            if entries[i]['end'] > time then active = active + 1 end
        end
    end
    mp.set_property_native('user-data/distildrba-danmaku', {
        state = control.state or 'loading', message = control.message or '',
        source = control.source or '', count = control.count or 0,
        scheduled = control.scheduled or 0, active = active, enabled = enabled(),
        renderer = 'libass-secondary', fps = mp.get_property_number('estimated-vf-fps') or 0,
    })
end
local function load_track()
    if not loaded or not control.ass_path then return end
    if data_revision ~= control.data_revision then
        local data = read_json(control.data_path)
        entries = data and data.entries or {}
        -- Replacing/reloading an external subtitle can change its track ID.
        -- Remove only our track and discover the newly assigned ID by filename.
        if track_id then unload() end
        if not track_id then
            local primary = mp.get_property_native('sid')
            mp.commandv('sub-add', control.ass_path, 'auto', 'DistilDRBA 弹幕', 'danmaku')
            mp.set_property_native('sid', primary or false)
            for _, track in ipairs(mp.get_property_native('track-list') or {}) do
                if track.type == 'sub' and track['external-filename'] == control.ass_path then
                    track_id = track.id
                    break
                end
            end
        end
        if track_id then data_revision = control.data_revision end
    end
    apply_visibility()
end
local function poll()
    local next_control = read_json(path)
    if not next_control then unload(); return end
    if next_control.revision ~= revision then
        if next_control.settings and next_control.settings.enabled ~= settings.enabled then
            override = nil
            os.remove(request_path)
        end
        control, settings = next_control, next_control.settings or {}
        revision = next_control.revision
        load_track()
    elseif loaded and not track_id then
        load_track()
    end
    status()
end
-- This timer is ONLY for settings/data/status. Native subtitle movement follows
-- the output video frames (90/96/120 fps, etc.), independent of this timer.
mp.add_periodic_timer(.5, poll)
mp.register_event('file-loaded', function() loaded = true; data_revision = nil; poll(); load_track() end)
mp.register_event('end-file', function() loaded = false; unload() end)
mp.register_event('shutdown', function()
    unload()
    os.remove(path)
    os.remove(path:gsub('%.json$', '.data.json'))
    os.remove(path:gsub('%.json$', '.ass'))
    os.remove(request_path)
end)
local function toggle()
    override = not enabled()
    local file = io.open(request_path, 'wb')
    if file then file:write(utils.format_json({enabled=override})); file:close() end
    apply_visibility(); status()
    mp.osd_message(override and '弹幕：开' or '弹幕：关')
end
mp.add_key_binding('d', 'toggle-danmaku', toggle)
mp.register_script_message('distildrba-danmaku-toggle', toggle)
poll()
