import io
import unittest
from unittest.mock import patch

from rife.dash import split_static_dash


class DashTests(unittest.TestCase):
    def split(self, xml):
        response = io.BytesIO(xml.encode())
        response.url = "https://cdn.test/redirect/manifest.mpd?token=manifest"
        opener = patch("rife.dash.build_opener")
        with opener as mocked:
            mocked.return_value.open.return_value = response
            result = split_static_dash("https://api.test/a.mpd", ["User-Agent: libmpv"])
            request = mocked.return_value.open.call_args.args[0]
            self.assertEqual(request.get_header("User-agent"), "libmpv")
        return result

    def test_signed_segmentbase_tracks_use_relative_base_without_losing_queries(self):
        self.assertEqual(self.split('''branding<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static">
          <BaseURL>https://media.test/root/</BaseURL><Period><BaseURL>episode/</BaseURL>
            <AdaptationSet mimeType="video/mp4"><SegmentBase indexRange="100-200"/>
              <Representation height="1080" bandwidth="100"><BaseURL>hd.m4s?a=1&amp;b=2</BaseURL></Representation>
              <Representation height="2160" bandwidth="200"><BaseURL>4k.m4s?a=3&amp;b=4</BaseURL></Representation>
            </AdaptationSet>
            <AdaptationSet mimeType="audio/mp4"><Representation><BaseURL>audio.m4s?token=signed</BaseURL>
              <SegmentBase indexRange="200-300"/></Representation></AdaptationSet>
          </Period></MPD>'''),
          ("https://media.test/root/episode/4k.m4s?a=3&b=4",
           "https://media.test/root/episode/audio.m4s?token=signed"))

    def test_live_template_encrypted_and_multiple_periods_keep_original_demuxer(self):
        for content in (
            '<MPD type="dynamic"><Period/></MPD>',
            '<MPD><Period/><Period/></MPD>',
            '<MPD><Period><ContentProtection/></Period></MPD>',
            '<MPD><Period><AdaptationSet mimeType="video/mp4"><Representation><BaseURL>a.mp4</BaseURL>'
            '<SegmentTemplate media="part-$Number$.m4s"/></Representation></AdaptationSet></Period></MPD>',
        ):
            with self.subTest(content=content):
                self.assertEqual(self.split(content), ("https://api.test/a.mpd", None))

    def test_regular_media_does_not_fetch_manifest(self):
        with patch("rife.dash.build_opener") as opener:
            self.assertEqual(split_static_dash("https://cdn.test/a.mp4", []),
                             ("https://cdn.test/a.mp4", None))
            opener.assert_not_called()
