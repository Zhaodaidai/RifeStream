# guoapp source integration

Runtime: https://github.com/Xanerix/guoapp commit `bec3088e701b76c1e6b5a1995266553da4869912` (GPL-3.0, see LICENSE).
Sorani: https://github.com/guoapp-modules/sorani commit `aa0a309aa53e12fd1945e396ccabdff17ddd1755`, module 1.0.2 (license retained in bundled/sorani/LICENSE).
Hongguo: module 1.0.9 embedded verbatim in the upstream public Android release app-v2.0.6-118, `guoapp-2.0.6+118-armeabi-v7a.apk`, lib/armeabi-v7a/libduanju_core.so.
Release: https://github.com/Xanerix/guoapp/releases/tag/app-v2.0.6-118
APK SHA256: `b549f96a6909e9c11d47c83c92693c023c27815acaddb48c9bf0ed9202bca4e3`.
main.js SHA256: `b080de7d167beef2cb0c507d20e9a04c8eb7e0d1bd7826cd604a6ff931a3772e`.
The JavaScript and manifest are the public release's embedded resources; private source repository access is not required to rebuild this integration.

Local integration adds cmd/rife-sources (stdio bridge and loopback-only account page). The vendored upstream source and original bundled module bytes are retained, with local core adapters for Rife. Passwords are sent only to the local login bridge and the upstream account API; only module sessions are persisted. Rife resolves stable queue entries on playback and uses decryptedUrl for encrypted Hongguo video.

Build: tools/build_sources.ps1 (Go 1.26.10+); portable runtime does not require Go installed.

Performance adapters: the desktop uses a randomized loopback HTTP request route (3 foreground slots, 1 background slot); the original stdio interface remains available. Hongguo short-play search publishes the signed video search response first and supplements extended search in the background. Scores use the exact-ID upstream score lookup. Season metadata loads after episode publication. Existing upstream recommendation caching is reused; the explicit Refresh Recommendations button forces a new feed. Per-request timing records are written under var/source-timings.jsonl.

Next-episode prebuffer uses the upstream preload/prefetch implementation (up to 4 MiB, 6 seconds and 8 requests; HLS warms the first two segments or about 8 seconds). The bridge routes preload to the background lane and exposes cancelRead/release. The desktop retains the returned playback session and proxy URL so playback reuses cached bytes, including the encrypted Hongguo stream cache used by decryptedUrl, and releases superseded plans. Playback metadata is probed before switching episodes.
