"""Open static SegmentBase DASH as its original independently seekable tracks.

Like yt-dlp's Bilibili formats, video and audio remain separate URLs. MPV then
uses its regular MP4 byte-range seeking instead of libavformat's DASH seeking.
"""

from urllib.parse import urljoin, urlsplit
from urllib.request import ProxyHandler, Request, build_opener
from xml.etree import ElementTree as ET
from rife.timing import timed


@timed("dash_manifest")
def split_static_dash(source, headers, proxy=None):
    if urlsplit(source).path.lower().endswith(".mpd") is False:
        return source, None
    request_headers = dict(header.split(":", 1) for header in headers)
    request_headers = {key.strip(): value.strip() for key, value in request_headers.items()}
    opener = build_opener(ProxyHandler({"http": proxy, "https": proxy})) if proxy else build_opener()
    with opener.open(Request(source, headers=request_headers), timeout=10) as response:
        payload = response.read(2 * 1024 * 1024 + 1)
        base = response.url
    if len(payload) > 2 * 1024 * 1024:
        raise ValueError("DASH 清单过大")
    # Some resolver endpoints prefix their XML with a branding marker.
    offset = payload.find(b"<MPD")
    if offset < 0:
        return source, None
    try:
        root = ET.fromstring(payload[offset:])
    except ET.ParseError as exc:
        raise ValueError("DASH 清单格式无效") from exc
    # ElementTree prefixes use the namespace URI without braces.
    namespace = root.tag.partition("}")[0].removeprefix("{")
    ns = {"d": namespace}
    if root.get("type", "static") != "static" or root.findall(".//d:ContentProtection", ns):
        return source, None
    periods = root.findall("d:Period", ns)
    if len(periods) != 1:
        return source, None

    def child_url(element, parent):
        node = element.find("d:BaseURL", ns)
        return urljoin(parent, node.text.strip()) if node is not None and node.text else parent

    period = periods[0]
    base = child_url(period, child_url(root, base))
    tracks = {"video": [], "audio": []}
    for adaptation in period.findall("d:AdaptationSet", ns):
        adaptation_base = child_url(adaptation, base)
        for representation in adaptation.findall("d:Representation", ns):
            mime = representation.get("mimeType", adaptation.get("mimeType", ""))
            kind = representation.get("contentType", adaptation.get("contentType", mime.split("/")[0]))
            segment = representation.find("d:SegmentBase", ns)
            if segment is None:
                segment = adaptation.find("d:SegmentBase", ns)
            # SegmentTemplate/List require the DASH demuxer and are kept intact.
            if kind not in tracks or segment is None:
                return source, None
            initialization = segment.find("d:Initialization", ns)
            if initialization is not None and initialization.get("sourceURL"):
                return source, None
            track_url = child_url(representation, adaptation_base)
            if track_url == base or urlsplit(track_url).scheme not in {"http", "https"}:
                return source, None
            try:
                quality = representation.get("id", "").removeprefix("video_")
                rank = (int(representation.get("height", adaptation.get("height", 0))),
                        int(quality) if quality.isdecimal() else 0,
                        int(representation.get("bandwidth", 0)))
            except ValueError:
                rank = (0, 0, 0)
            tracks[kind].append((rank, track_url))
    if not tracks["video"]:
        return source, None
    video = max(tracks["video"], key=lambda track: track[0])[1]
    audio = max(tracks["audio"], key=lambda track: track[0])[1] if tracks["audio"] else None
    return video, audio
