-- Danmaku is independent of both subtitle slots, including during GPU fallback.
local mp = require 'mp'
local utils = require 'mp.utils'
local path = os.getenv('RIFE_DANMAKU')
if not path or path == '' then return end
local osd = os.getenv('RIFE_PC_DANMAKU') ~= '1'
local publish, loaded, override, revision
local control, settings, entries = {}, {}, {}
local overlay = mp.create_osd_overlay('ass-events')
local active = 0

local function read(filename)
    local file = filename and io.open(filename, 'rb')
    if not file then return end
    local value = utils.parse_json(file:read('*a'))
    file:close()
    return value
end
local function enabled()
    if override ~= nil then return override end
    return settings.enabled ~= false
end
local function clear()
    active = 0
    if overlay.data ~= '' then overlay:remove(); overlay.data = '' end
end
local function draw()
    if not osd or not loaded or not enabled() or #entries == 0 then clear(); return end
    local time = mp.get_property_number('time-pos')
    local d = mp.get_property_native('osd-dimensions')
    if not time or not d or d.h <= 0 or d.w <= 0 then clear(); return end
    time = time - (settings.delay or 0)
    local left, top = d.ml or 0, d.mt or 0
    local width, height = d.w - left - (d.mr or 0), d.h - top - (d.mb or 0)
    if width <= 0 or height <= 0 then clear(); return end
    local scale = height / 720
    local font = (settings.fontSize or 24) * scale
    local alpha = math.floor(255 * (1 - (settings.opacity or 100) / 100) + .5)
    local style = string.format('\\r\\fnMicrosoft YaHei\\fs%.2f\\bord%.2f\\shad0\\3c&H000000&\\alpha&H%02X&\\q2\\clip(%d,%d,%d,%d)',
        font, 1.2 * scale, alpha, left, top, left + width, top + height)
    -- The slowest supported speed (0.1x) permits 80-second rolling comments.
    local low, high = 1, #entries + 1
    while low < high do
        local mid = math.floor((low + high) / 2)
        if entries[mid].time < time - 80 then low = mid + 1 else high = mid end
    end
    local lines = {}
    for i = low, #entries do
        local e = entries[i]
        if e.time > time then break end
        if time < e['end'] then
            local x, align = width / 2, 8
            if e.mode == 1 then
                align = 7
                x = width - (time - e.time) / (e['end'] - e.time) * (width + e.width * scale)
            end
            local rgb = e.color or 0xffffff
            -- Source text was sanitized by the scheduler before publication.
            lines[#lines+1] = string.format('{%s\\an%d\\pos(%.2f,%.2f)\\1c&H%02X%02X%02X&}%s',
                style, align, left + x, top + e.y * scale, rgb % 256,
                math.floor(rgb / 256) % 256, math.floor(rgb / 65536) % 256, e.text)
        end
    end
    active = #lines
    if active == 0 then clear(); return end
    local data = table.concat(lines, '\n')
    if overlay.data ~= data or overlay.res_x ~= d.w or overlay.res_y ~= d.h then
        overlay.res_x, overlay.res_y, overlay.data = d.w, d.h, data
        overlay:update()
    end
end
local function status()
    if not osd then return end
    mp.set_property_native('user-data/rife-danmaku', {
        state=control.state or 'loading', message=control.message or '', source=control.source or '',
        count=control.count or 0, scheduled=control.scheduled or 0, active=active, enabled=enabled(),
        renderer='osd-overlay', fps=mp.get_property_number('estimated-vf-fps') or 0,
    })
end
local function poll()
    local next_control = read(path)
    if not next_control then return end
    if next_control.revision ~= revision then
        if osd then
            local data = read(next_control.data_path)
            if not data or not data.entries then return end
            entries = data.entries
        else
            publish(path, next_control)
        end
        control, settings = next_control, next_control.settings or {}
        revision, override = control.revision, nil
        draw()
    end
    status()
end
local function set_osd(value)
    if osd == value then return end
    osd, revision, entries = value, nil, {}
    clear()
    if osd then
        mp.observe_property('time-pos', 'number', draw)
        mp.observe_property('osd-dimensions', 'native', draw)
    else
        mp.unobserve_property(draw)
        mp.set_property_native('user-data/rife-danmaku', nil)
    end
    poll()
end
local function toggle()
    if not control.session_id then return end
    override = not enabled()
    local file = io.open(path:gsub('%.json$', '.request.json'), 'wb')
    if file then
        file:write(utils.format_json({session_id=control.session_id, settings={enabled=override}}))
        file:close()
    end
    draw(); status()
    mp.osd_message(override and '弹幕：开' or '弹幕：关')
end
mp.register_script_message('rife-set-context', function(next_path)
    clear()
    if not osd then publish(nil, nil) end
    path, revision, override = next_path, nil, nil
    control, settings, entries = {}, {}, {}
    poll()
end)
mp.add_key_binding('d', 'toggle-danmaku', toggle)
mp.register_script_message('rife-danmaku-toggle', toggle)
mp.register_event('file-loaded', function() loaded = true; poll(); draw() end)
mp.register_event('end-file', function() loaded = false; clear() end)
mp.add_periodic_timer(.5, poll)
if osd then
    osd = false
    set_osd(true)
else
    publish = dofile(os.getenv('RIFE_PC_DANMAKU_DIR') .. '/danmaku_native.lua')(set_osd)
    poll()
end
