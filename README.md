# Invisium

A web browser engine written from scratch in Rust, and **InvisBrowser**, a small privacy-first
browser built on it.

"From scratch" is the point of the project: the HTML parser, CSS parser and cascade, layout,
painting, the JavaScript engine, the regular-expression engine, the HTTP stack, URL and cookie
handling and the SVG rasteriser are all implemented in this repository. No code from Chromium,
WebKit, Gecko or Servo is used, and no crate that does the engine's own job. Third-party crates
are used only for platform plumbing: the GPU API (`wgpu`), TLS cryptography (`rustls`), image
codecs (`image`), glyph outlines (`ab_glyph`), windowing (`winit`) and the Tor protocol (`arti`).
That includes the graphics stack pages see: the 2D canvas is a software rasteriser written here,
and WebGL is a state machine plus a GLSL-to-WGSL shader translator written here, on top of `wgpu`.

This is work in progress. It is not a finished browser.

## Fair warning

- **No outside security assessment has been done.** Every part that reads untrusted input (the
  HTML, CSS and JavaScript engines, the image and font paths, the network stack) is new code
  that nobody outside the project has audited. A first review of our own and a small fuzzer of
  our own have found faults that are now fixed, but they covered only part of the code and
  known gaps remain. Pages are not sandboxed: the browser is one ordinary
  process with your user account's rights. Do not use it for banking, accounts you care about
  or anything else where a malicious page could hurt you.
- **It is still fingerprintable, because it is custom.** The privacy features cut down on
  tracking by cookies, trackers and tracking parameters, and can hide your network address
  behind a proxy or Tor. They do not make you blend in. A from-scratch engine behaves unlike
  every mainstream browser (which script and CSS features exist, how pages are laid out, how
  it speaks TLS and HTTP), so a site that looks can tell this browser apart from all others,
  and very few people run it. With Tor turned on, your traffic goes through Tor, but you do
  not look like Tor Browser's other users: do not rely on it for anonymity.

![Wikipedia rendered with scripts running](screenshots/readme-wikipedia.png)

## Status

| Area | State |
|---|---|
| Static sites (Wikipedia, Hacker News, documentation, blogs) | Render well |
| HTML parsing | The standard's tree-construction state machine: misnested formatting tags, tables, templates with real content fragments, inline SVG and MathML, comments, all named character references; bounded against hostile markup |
| JavaScript | Own engine: ES2022-level language, promises/async, generators, Proxy, RegExp (with Unicode property escapes), `Date`, typed arrays, `BigInt`, ES modules and import maps, a fixed-locale `Intl`. Off by default in the browser ("JavaScript (experimental)" setting). |
| DOM | Events (pointer and mouse input with capture, presses and releases, keyboard, wheel), selectors, forms, timers, `fetch`/XHR (CORS enforced in the network stack), `WebSocket`, shadow DOM and custom elements, `MutationObserver`, `Selection` and `Range`, `getComputedStyle` for every supported property, namespaces (`createElementNS`), `URL`, storage (session only), `TextEncoder`, `crypto.getRandomValues`, `crypto.subtle.digest`, `CompressionStream` / `DecompressionStream`, XPath (`document.evaluate`), `requestAnimationFrame`, `IntersectionObserver`, `ResizeObserver`, file inputs, modal dialogs, `<select>` lists, stylesheet objects (`document.styleSheets`, `insertRule`, `deleteRule`; another site's sheet cannot be read) |
| Style and layout | Style is incremental: a change restyles only the elements it can reach (one class change on a 50,000-element page takes well under a millisecond instead of a full pass). A change that layout does not read (colours, backgrounds, opacity, a transform's value) repaints without laying out; a check mode (`INVIS_LAYOUT_CHECK=1`) compares every kept layout with a full one |
| Editing and selection | Typing in text fields (caret, selection, word and line movement, copy / cut / paste on the user's keys only); selecting and copying page text, also inside scrolled and transformed content |
| Scrolling | Boxes with `overflow` scroll on their own, up-down and sideways: wheel, Shift+wheel and a touchpad's sideways turn (what is left passes outwards, also out of a frame), keys, `scrollTop` / `scrollTo` / `scrollIntoView` (smooth too), `scroll` events, sticky inside a box. Scrollbars can be dragged and their tracks clicked, for the page and for inner boxes. The document scrolls in the window itself, so a busy page still scrolls and its scrollbar still drags |
| Find, history, bookmarks | Find in page (Ctrl+F): matches across inline markup, highlighted also inside scrolled and transformed content; the page cannot see the query and it is not carried over to other tabs or pages. History (in memory; keeping it on disk is an opt-in setting), bookmarks (Ctrl+D), and address-bar suggestions from both with nothing sent anywhere while typing. The actions of the browser's own pages need a per-run token and never run from a command-line address. Bookmarks can be kept in folders. A tab's history belongs to the browser: a page cannot trap Back or leave one site's address over another site's content, and Reload, Back and Forward send an address again as whoever asked for it first |
| Context menu | Right click, the Menu key or Shift+F10 open the browser's own menu: open a link or image in a new tab, copy its address, save an image, copy or search the selection, cut / copy / paste / select all in a text field, back / forward / reload, bookmark, find. A page that handles `contextmenu` itself keeps its own menu; Shift+right-click shows the browser's. The menu acts on what was under the pointer when it opened; a page cannot open, change or observe it |
| Animation and graphics | CSS transitions and `@keyframes` animations, `Element.animate`, 2D transforms, `position: sticky`, smooth scrolling, web fonts (WOFF2/TrueType/OpenType, kept separate per page), inline SVG with gradients and dashed strokes |
| Canvas | 2D canvas (software rasteriser: paths, strokes, gradients, patterns, text, compositing, shadows); WebGL 1 and 2 (own GLSL ES 1.00/3.00 translator; three.js scenes run). Limits and identification strings are fixed values, not the machine's. Pictures, canvases and bitmaps as sources (with origin-clean rules), `toDataURL` / `toBlob`, `Path2D`, `ImageBitmap`, `OffscreenCanvas` (also in workers). Not yet: named uniform blocks, shadow samplers |
| Frames | `<iframe>` documents load, paint inside the page, take input, and talk to the embedding page with `postMessage`; each document has its own script engine, so there is no direct access between documents. A request made by a frame is judged as that frame's (cookies, referrer, the local-network guard), also when a link in it opens a new tab |
| WebAssembly | Own decoder, validator and interpreter (core 1.0 plus sign extension, saturating conversions, multi-value, bulk memory, reference types and 128-bit SIMD); the `WebAssembly` script API with per-document limits. An interpreter, so far slower than a compiling engine. Not yet: threads and shared memory, exception handling, tail calls |
| Web workers | Dedicated workers (`new Worker`, classic and module, `importScripts`, `fetch`, `WebSocket`, structured clone with transferable buffers, message ports and bitmaps), each on its own thread with its own script engine. Not yet: shared and service workers |
| Tabs | Every tab's page runs on its own thread and talks to the window through messages: a page that hangs can be stopped without freezing the browser |
| Script-heavy sites | Wikipedia and Hacker News run their scripts cleanly; DuckDuckGo's results page, YouTube's signed-out home page and GitHub repository pages render; a large map site draws the first view of its map; a game against the computer on a large chess site plays (slowly: its engine runs in the WebAssembly interpreter); many others still fail |
| Privacy | Tracker blocking, HTTPS-only mode, tracking-parameter stripping, partitioned in-memory cookies and cache, DNS-over-HTTPS, HTTP/SOCKS5 proxies, embedded Tor (optional feature), fixed generic user agent, `Intl`/`Date` always report `en-US`/UTC, public pages cannot reach local-network addresses, directly or through a redirect; SameSite cookies are judged by the document that asks, frames included; referrers are cut to the origin across sites, and a page's own referrer rules can only reduce them further |
| Images | `<img loading="lazy">` and lazy frames are requested only when they come near the viewport (also inside scroll containers and moving content), with bounded work per frame; with scripts off every image loads at once, so lazy loading cannot be used to follow scrolling without script |
| Downloads | Files a server sends as attachments and files a page makes itself (`blob:` addresses, `<a download>`) are saved to the Downloads folder |
| Not there yet | Video and audio (the parts are being built in `invisium-media`: our own MP4 and WebM readers, a player core, the system's decoders on Windows and macOS; nothing plays in a page yet), HTTP/2 by default (the connection code is in, switched off until it has been checked on more sites; `INVIS_HTTP2=1` turns it on), compiling script functions only when first called (written, switched off: `INVISIUM_JS_LAZY=1` turns it on), laying out only the changed part of a page (layout is still all or nothing) |

| | |
|---|---|
| ![DuckDuckGo results](screenshots/readme-duckduckgo.png) | ![YouTube signed-out home](screenshots/readme-youtube.png) |
| DuckDuckGo's results page (scripts on) | YouTube's signed-out home page (scripts on) |
| ![New-tab page](screenshots/readme-newtab.png) | |
| The browser's own new-tab page | |

## Building

Requires stable Rust (1.92 or newer). Developed on Windows 10/11 with the MSVC toolchain; other
platforms are a goal, not yet a tested target.

```sh
cargo test --workspace                 # all tests
cargo run -p invisbrowser              # the browser window
cargo run -p invisbrowser -- https://en.wikipedia.org/wiki/Cat
cargo run --release -p invisbrowser --features tor     # with the embedded Tor client
```

Render a page without a window:

```sh
cargo run -p invisbrowser -- --screenshot <address> out.png --width 1280 --height 900 --dump
cargo run -p invisbrowser -- --screenshot <address> out.png --js --console
```

`--dump` prints page statistics (nodes, boxes, memory, network), `--js` runs the page's scripts,
`--console` prints what they log, `--eval "<javascript>"` runs one more script after load,
`--scroll Y` looks further down the page (`--after MS` lets animations run that long first).

## Layout of the workspace

| Crate | What it is |
|---|---|
| `crates/invisium` | Engine core: HTML parser, CSS parser and cascade, fonts, layout (block, inline, flex, grid, table), paint, the `Page` type, and the DOM bindings for scripts |
| `crates/invisium-js` | JavaScript engine: lexer, parser, bytecode compiler, VM, garbage collector, built-ins, embedding API |
| `crates/invisium-regex` | ECMAScript regular-expression engine (backtracking, UTF-16) |
| `crates/invisium-net` | URL, HTTP/1.1, TLS, privacy policy pipeline, cookies, cache, DNS-over-HTTPS, proxies, Tor, CORS, framing rules, WebSocket client, downloads to a file |
| `crates/invisium-gfx` | GPU renderer (wgpu), glyph atlas, image decoding, SVG rasteriser, and the GPU side of WebGL |
| `crates/invisium-glsl` | Shader translator: GLSL ES 1.00 / 3.00 to WGSL, with the reflection data WebGL reports |
| `crates/invisium-gl` | WebGL 1 / 2 state machine on the CPU: objects, validation, errors, pixel conversion; emits GPU commands |
| `crates/invisium-canvas` | 2D canvas: `CanvasRenderingContext2D` state machine and software rasteriser |
| `crates/invisium-draw` | Display-list types shared by the painter, the renderer and the browser UI, and the WebGL command contract |
| `crates/invis-chrome` | Browser UI kit: tabs, toolbar, address bar, privacy panel, internal pages |
| `crates/invisbrowser` | The application: window, tabs, navigation, settings, screenshot mode |

## License

MIT. See [LICENSE](LICENSE). The bundled Geist fonts are under the SIL Open Font License.
