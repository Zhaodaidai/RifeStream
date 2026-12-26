-- Stable local-MPV bridge: playlist navigation and desktop commands replace
-- the current file inside the existing MPV process.
local mp = require 'mp'
local utils = require 'mp.utils'
local control_path = os.getenv('RIFE_LOCAL_CONTROL')
local request_path = os.getenv('RIFE_LOCAL_REQUEST')
local queue_path = os.getenv('RIFE_LOCAL_QUEUE')
local last_revision = 1
local active_session = os.getenv('RIFE_NATIVE_SESSION')

local function read(path)
    if not path then return nil end
    local f = io.open(path, 'rb'); if not f then return nil end
    local v = utils.parse_json(f:read('*a')); f:close(); return v
end
local function write(path, value)
    if not path then return end
    local f = io.open(path .. '.tmp', 'wb'); if not f then return end
    f:write(utils.format_json(value)); f:close()
    os.remove(path); os.rename(path .. '.tmp', path)
end
local function request(id)
    if id then write(request_path, {id=id, session=active_session, at=os.time(), source='mpv'}) end
end
local function step(direction)
    local queue = read(queue_path) or {}
    local index
    for i, item in ipairs(queue.items or {}) do if item.id == queue.current_id then index = i; break end end
    index = (index or 1) + direction
    if queue.items and queue.items[index] then request(queue.items[index].id) end
end
mp.register_script_message('rife_queue_next', function() step(1) end)
mp.register_script_message('rife_queue_prev', function() step(-1) end)
local function show_queue()
    local queue = read(queue_path) or {}
    local items = {}
    for _, item in ipairs(queue.items or {}) do
        items[#items+1] = {title=item.title or item.id, active=item.id == queue.current_id,
            value={'script-message', 'rife_queue_play', item.id}}
    end
    mp.commandv('script-message-to', 'uosc', 'open-menu', utils.format_json({
        type='rife-playlist', title='播放队列', items=items,
    }))
end
mp.register_script_message('rife_queue_show', show_queue)
mp.register_script_message('rife_queue_play', request)
mp.add_key_binding('shift+p', 'rife-playlist', show_queue)
mp.add_key_binding('shift+n', 'rife-next', function() mp.commandv('script-message', 'rife_queue_next') end)
mp.add_key_binding('shift+b', 'rife-previous', function() mp.commandv('script-message', 'rife_queue_prev') end)

local _ucrt
local function setenv(name, value)
    local crt = assert(_ucrt, 'LuaJIT UCRT environment bridge unavailable')
    if crt._putenv_s(name, tostring(value or '')) ~= 0 then error('Unable to update MPV process environment') end
end
local ffi_ok, ffi = pcall(require, 'ffi')
if ffi_ok then
    local ok = pcall(ffi.cdef, 'int _putenv_s(const char *name, const char *value);')
    if ok then local loaded, library = pcall(ffi.load, 'ucrtbase'); if loaded then _ucrt = library end end
end

local pending
local active_command
mp.add_hook('on_load', 50, function()
    if not pending then return end
    local command = pending
    active_command = command
    pending = nil
    local ok, err = pcall(function()
            -- CLI audio-file appends to the process-wide list. Replace it per
            -- episode, including an empty list for media with embedded audio.
            local audio = command.media.audio
            local files = type(audio) == 'string' and audio ~= '' and {audio} or {}
            assert(mp.set_property_native('file-local-options/audio-files', files))
            assert(mp.set_property_native('file-local-options/http-header-fields', command.media.headers or {}))
            -- Native maps avoid loadfile's nested comma/equals parsers. Always
            -- replace both properties so DASH/HLS options cannot leak to MKV.
            local input = command.input or {}
            assert(mp.set_property_native('file-local-options/demuxer-lavf-format', input.format or ''))
            local demuxer = input.demuxer_options or {}
            if next(demuxer) then
                assert(mp.set_property_native('file-local-options/demuxer-lavf-o', demuxer))
            else
                -- Lua's empty table is an array node, not an MPV key/value map.
                assert(mp.set_property('file-local-options/demuxer-lavf-o', ''))
            end
            local item = command.item
            active_session = command.session
            for name, value in pairs({
                RIFE_NATIVE_MODEL=command.model_path,
                RIFE_NATIVE_CONFIG=command.config_path,
                RIFE_NATIVE_WIDTH=command.width,
                RIFE_NATIVE_HEIGHT=command.height,
                RIFE_OUTPUT_WIDTH=command.output_width,
                RIFE_OUTPUT_HEIGHT=command.output_height,
                RIFE_FXFG=command.fxfg or 1,
                RIFE_FACTOR_NUM=command.factor_num,
                RIFE_FACTOR_DEN=command.factor_den,
                RIFE_NATIVE_SESSION=command.session,
                RIFE_NATIVE_STATUS=command.root .. '/var/mpv-' .. command.session .. '.json',
                RIFE_PROGRESS=command.progress,
                RIFE_PROGRESS_METADATA=utils.format_json({title=item.title,official_url=item.source,online_work=item.online_work}),
                RIFE_DANMAKU=command.directory .. '/danmaku-control.json',
            }) do setenv(name, value) end
            mp.commandv('vf', 'remove', '@rife')
            mp.commandv('script-message-to', 'status', 'rife-set-context', utils.format_json({
                session=command.session,
                status=command.root .. '/var/mpv-' .. command.session .. '.json',
                progress=command.progress,
                metadata={title=item.title,official_url=item.source,online_work=item.online_work},
            }))
            mp.commandv('script-message-to', 'danmaku', 'rife-set-context', command.directory .. '/danmaku-control.json')
            mp.set_property('force-media-title', item.title or '')
            if not command.test_mode then mp.commandv('vf', 'add', '@rife:rife-cuda') end
    end)
    if not ok then mp.msg.error('RIFE queue reload failed: ' .. tostring(err)) end
end)
local function apply(command)
    pending = command
    -- MPV loadfile parses comma-separated options. Quote values by byte length.
    local function escape(value)
        local text = tostring(value or '')
        return '%' .. #text .. '%' .. text
    end
    local options = {'start=' .. tostring(command.start),
        'http-proxy=' .. escape(command.media.http_proxy),
        'length=' .. (command.length > 0 and tostring(command.length) or 'none')}
    local ok, err = mp.commandv('loadfile', command.media.video, 'replace', '-1', table.concat(options, ','))
    if not ok then pending = nil; mp.msg.error('RIFE queue loadfile failed: ' .. tostring(err)) end
end

-- A failed HTTP range seek can make the demuxer resync to the physical
-- end of the file. Recover the requested clock, never that spurious EOF clock.
local seek_target, seek_in_flight, seek_paused
local recovering = false
local retries = 0
local retry_timer, end_timer
local generation = 0
local advanced_generation
local function cancel(timer)
    if timer then timer:kill() end
end
local function reset_recovery()
    generation = generation + 1
    cancel(retry_timer); retry_timer = nil
    cancel(end_timer); end_timer = nil
    seek_target, seek_in_flight = nil, false
    recovering, retries = false, 0
    mp.set_property_native('user-data/rife-seek-recovery', false)
end
local function context()
    local command = active_command or read(control_path)
    if command and command.session == active_session and command.media then return command end
end
local function remote(command)
    return command and command.media.video:match('^https?://') ~= nil
end
local function at_end(command)
    local finish = mp.get_property_number('duration')
    if command and command.length and command.length > 0 then
        finish = command.start + command.length
    end
    return finish and seek_target and seek_target >= finish - 1
end
local function recover_seek()
    local command = context()
    if not remote(command) or not seek_target or at_end(command) then return false end
    recovering = true
    mp.set_property_native('user-data/rife-seek-recovery', true)
    cancel(end_timer); end_timer = nil
    if retry_timer then return true end
    if retries >= 3 then
        mp.msg.error('HTTP seek recovery exhausted; retaining the current episode and progress')
        mp.commandv('show-text', '跳转网络请求失败，请重试跳转', 5000)
        return true
    end
    retries = retries + 1
    local owned = generation
    retry_timer = mp.add_timeout(0.5 * retries, function()
        retry_timer = nil
        if owned ~= generation then return end
        local current = context()
        if not current or current.session ~= command.session then return end
        local retry = {}
        for key, value in pairs(current) do retry[key] = value end
        retry.start = seek_target
        -- Preserve an existing skip-outro boundary across the reopen.
        if current.length and current.length > 0 then
            retry.length = math.max(0, current.start + current.length - seek_target)
        end
        mp.msg.warn('Reopening the same HTTP media after a failed seek at ' .. seek_target)
        apply(retry)
    end)
    return true
end
mp.register_event('seek', function()
    if recovering then return end
    seek_target = mp.get_property_number('time-pos')
    seek_paused = mp.get_property_bool('pause', false)
    seek_in_flight = true
    retries = 0
end)
mp.observe_property('time-pos', 'number', function(_, position)
    if seek_in_flight and not recovering and position and
       mp.get_property_bool('seeking', false) then
        seek_target = position
    end
end)
-- Prefer explicit script labels over container language (often just 'chi').
local function contains_any(text, labels)
    for _, label in ipairs(labels) do
        if text:find(label, 1, true) then return true end
    end
    return false
end
local function subtitle_rank(track)
    local filename = (track['external-filename'] or ''):match('[^/\\]+$') or ''
    local title = (track.title or ''):lower()
    local lang = (track.lang or ''):lower()
    local function script(text)
        local tags = ' ' .. text:gsub('_', '-') .. ' '
        if contains_any(tags, {'简', '簡', 'simplified', 'hans', 'zh-cn', 'zh-sg', 'chs'})
            or tags:find('%f[%a]sc%f[%A]') or tags:find('%f[%a]gb%f[%A]') then return 3 end
        if contains_any(tags, {'繁', 'traditional', 'hant', 'zh-tw', 'zh-hk', 'cht'})
            or tags:find('%f[%a]tc%f[%A]') then return 1 end
    end
    local label = title .. ' ' .. filename:lower()
    local kind = script(title) or script(lang) or script(filename:lower())
    if not kind then
        if lang:match('^zh%f[%A]') or lang:match('^zho%f[%A]') or lang:match('^chi%f[%A]')
            or contains_any(label, {'中文', '汉语', '漢語', '中字', 'chinese', '中日', '中英'}) then
            kind = 2
        else
            return 0
        end
    end
    local bilingual = contains_any(label, {'日', '英', '双语', '雙語', 'bilingual', 'english', 'japanese', 'jpn', 'eng'})
        or label:find('%f[%a]en%f[%A]') or label:find('%f[%a]ja%f[%A]')
    return kind * 10 - (bilingual and 1 or 0) - (track.forced and 2 or 0)
end
local function prefer_chinese_subtitles()
    local current = mp.get_property_native('sid')
    local secondary = mp.get_property_native('secondary-sid')
    local best, rank = nil, 0
    for _, track in ipairs(mp.get_property_native('track-list') or {}) do
        if track.type == 'sub' and track.id ~= secondary then
            local score = subtitle_rank(track)
            if score > rank or (score == rank and score > 0 and track.id == current) then
                best, rank = track.id, score
            end
        end
    end
    if best and best ~= current then mp.set_property_native('sid', best) end
end

mp.register_event('file-loaded', function()
    -- Never override manual switches on seek, resume or track-list changes.
    if not recovering then prefer_chinese_subtitles() end
    -- Keyframe seeks can land video seconds before the external audio track.
    -- Use file-local options so a muxed episode retains its normal seek policy.
    local files = mp.get_property_native('audio-files')
    if type(files) == 'table' and #files > 0 then
        mp.set_property('file-local-options/hr-seek', 'yes')
    end
    if recovering then
        mp.set_property_bool('pause', seek_paused == true)
    elseif active_command then
        -- keep-open pauses at EOF; a controller-requested next file must resume.
        mp.set_property_bool('pause', false)
    end
end)
mp.register_event('playback-restart', function()
    local position = mp.get_property_number('time-pos')
    if not seek_target or (position and math.abs(position - seek_target) <= 5) then
        reset_recovery()
    end
end)
mp.enable_messages('warn')
mp.register_event('log-message', function(event)
    if not seek_in_flight or not event.text then return end
    -- Corrupt packets can be recoverable while a seek is still buffering.
    -- Only a transport seek failure warrants reopening the current file.
    if event.prefix == 'ffmpeg' and event.text:find('Seek failed (to ', 1, true) then
        recover_seek()
    end
end)
local function poll()
    local command = read(control_path)
    if command and command.revision and command.revision > last_revision then
        last_revision = command.revision
        -- A published revision for the active session is already applied.
        if command.session == active_session then return end
        reset_recovery()
        active_command = command
        apply(command)
    end
end
mp.add_periodic_timer(0.2, poll)
local function finish(reason)
    if reason ~= 'eof' and reason ~= 'error' then return end
    if recovering or (seek_in_flight and not at_end(context())) then
        if recover_seek() then return end
    end
    if reason == 'eof' and advanced_generation ~= generation then
        -- FFmpeg's asynchronous seek-error log can follow end-file. Give it a
        -- chance to claim recovery before dispatching an irreversible next item.
        local owned = generation
        cancel(end_timer)
        end_timer = mp.add_timeout(0.15, function()
            end_timer = nil
            if owned ~= generation or recovering or advanced_generation == owned then return end
            advanced_generation = owned
            mp.commandv('script-message', 'rife_queue_next')
        end)
    end
end
mp.register_event('end-file', function(event) finish(event.reason) end)
-- With keep-open=yes, reaching EOF pauses on the last frame without unloading
-- the file, so end-file is not emitted until a later load/stop. Watch the actual
-- EOF state too; both paths share recovery, debounce and once-per-generation guards.
mp.observe_property('eof-reached', 'bool', function(_, reached)
    if reached then finish('eof') end
end)
mp.register_event('shutdown', reset_recovery)
