-- Real bundled MPV regression: use the production queue bridge and local silent media.
local mp = require 'mp'
local utils = require 'mp.utils'
local dir = assert(mp.get_opt('fixture'))
local control = assert(os.getenv('RIFE_LOCAL_CONTROL'))
local cases = {
    {file='video.m3u8', input={format='',demuxer_options={http_persistent='0',allowed_extensions='ALL',extension_picky='0'}}},
    {file='video.mp4', input={format='',demuxer_options={}}},
    {file='video.mpd', input={format='dash',demuxer_options={protocol_whitelist='file,http,https,tcp,tls,crypto'}}},
    {file='video.mp4', input={format='',demuxer_options={}}},
}
local loaded = 0
local function fail(reason)
    print('INPUT_RELOAD_ERROR=' .. tostring(reason))
    mp.commandv('quit', 1)
end
local function publish(case)
    local command = {revision=loaded+1,session='fixture-'..loaded,root=dir,directory=dir,
        progress=dir..'/progress.json',start=0,length=0,test_mode=true,
        item={id='fixture',title='Silent input reload regression'},
        media={video=dir..'/'..case.file,headers={}},input=case.input,
        model_path='',config_path='',width=640,height=384,output_width=640,output_height=360,
        factor_num=1,factor_den=1,fxfg=1}
    local f = assert(io.open(control..'.tmp','wb'))
    f:write(utils.format_json(command)); f:close()
    os.remove(control); assert(os.rename(control..'.tmp',control))
end
mp.register_event('file-loaded',function()
    local ok,err=pcall(function()
        if loaded > 0 then
            local case=cases[loaded]
            assert(mp.get_property_number('width')==640,'no decoded video')
            local options=mp.get_property_native('file-local-options/demuxer-lavf-o') or {}
            for key,value in pairs(case.input.demuxer_options) do
                assert(options[key]==value,'missing/wrong demuxer option '..key..'='..tostring(options[key]))
            end
            for key in pairs(options) do assert(case.input.demuxer_options[key]~=nil,'stale demuxer option '..key) end
            print('INPUT_RELOAD_OK='..case.file)
        end
        loaded=loaded+1
        if loaded>#cases then
            print('INPUT_RELOAD_VERIFIED hls=true dash=true plain_reset=true')
            mp.commandv('quit',0)
        else
            mp.add_timeout(.2,function() publish(cases[loaded]) end)
        end
    end)
    if not ok then fail(err) end
end)
mp.register_event('end-file',function(event)
    if event.reason=='error' then fail(event.error or 'media open failed') end
end)
mp.add_timeout(20,function() fail('reload timed out') end)
