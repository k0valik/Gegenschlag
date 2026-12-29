I inspected all **12 open CodeQL alerts**. They were raised against `8e7beef`; the flagged code is unchanged at current HEAD `f154d75`. **I did not modify anything, and the working tree is clean.**

## Recommended remediation plan

### #12 — Incomplete URL substring sanitization
**`scripts/check-upstream-dependencies.js:54` · warning**

`url.startsWith('https://api.github.com')` also matches lookalikes such as `https://api.github.com.evil.example`, which could attach `Authorization: Bearer …` to the wrong host.

**Change:** Parse the URL once and attach the token only when the origin is exactly `https://api.github.com`:

- `protocol === 'https:'`
- `hostname === 'api.github.com'`
- port is empty or `443`
- no embedded credentials

**Tests:** Verify token attachment for the real API origin and rejection of lookalike hosts, subdomains, `http`, and credential-bearing URLs. The current call sites use fixed GitHub URLs, so this is primarily hardening against future misuse.

---

### #11 — Improper code sanitization
**`scripts/screenshots-recording.js:280` · error**

Seed data is interpolated into JavaScript source strings using `JSON.stringify`, then executed through Electron’s `executeJavaScript`. `JSON.stringify` is likely safe for this particular non-HTML sink, but generating executable code from data is unnecessarily fragile.

**Change:** Replace generated `eval`/`waitFor` source strings with a structured screenshot plan:

- Plan entries contain an allowlisted action name and data payload, e.g. `{ action: 'seedQueue', payload: … }`.
- Pass payloads to the renderer over IPC or a dev-only preload bridge.
- Keep the executed JavaScript fixed and select actions through a small allowlist.
- Replace generated `waitFor` expressions with named predicates or data-driven checks.

**Tests:** Use a hostile seed containing quotes, backticks, `${…}`, newlines, `</script>`, and backslashes; assert it remains data and cannot alter execution.

---

### #10 — Incomplete HTML attribute sanitization
**`tests/store-history.test.js:110` · warning · test-only**

The test simulates DOM serialization by replacing `<` and `>` inside an attribute, but does not correctly escape `&` or quotes.

**Change:** Prefer parsing and re-serializing the fixture with the same HTML parser proposed for #4/#5. If a helper is retained, implement a complete attribute encoder in the correct order: `&`, `"`, `<`, `>`.

**Tests:** Include attribute values containing quotes, ampersands, angle brackets, and mixed content.

---

### #9 — Bad HTML filtering regexp
**`tests/pages.test.js:117` · warning · test-only**

The test uses `/<script\b([^>]*)>/g` to inspect `index.html`. It is not a production sanitizer, but regex-based HTML parsing is the wrong tool and misses browser-accepted variants such as uppercase tags.

**Change:** Parse `src/renderer/index.html` with a maintained HTML parser such as `parse5`, then inspect the resulting script nodes. Assert each has a `src` attribute and a `defer` attribute.

**Tests:** Keep the existing behavioral assertions, but operate on parsed nodes rather than regex matches.

---

### #8 — Bad HTML filtering regexp
**`tests/editor-handoff.test.js:413` · warning · test-only**

The assertion removes `<script…>` with a case-sensitive regex before checking the result. It is redundant with the surrounding exact assertions and is itself flagged as unsafe HTML filtering.

**Change:** Remove this regex-based assertion. Parse the generated HTML and assert there are no `script` elements, while retaining the existing exact checks for escaped hostile strings and the CSP.

**Tests:** Assert DOM structure rather than transforming HTML with a regex.

---

### #7 — Incomplete string escaping or encoding
**`src/lib/share.js:32` · warning**

`fpath()` implements custom FFmpeg filtergraph path quoting. CodeQL reports incomplete backslash handling. This may be partially false because the function normalizes `\` to `/`, but the escaping rules are context-specific and currently untested.

**Change:** Extract a named, documented `quoteFfmpegFilterPath()` helper with explicit FFmpeg filtergraph escaping rules and a tested replacement order. Avoid raw path interpolation wherever FFmpeg permits it.

**Tests:** Cover Windows and POSIX paths, spaces, single quotes, colons, backslashes, newlines, Unicode, and mixed separators. If the helper is proven correct and CodeQL still cannot model FFmpeg’s grammar, dismiss the alert with that evidence rather than adding incorrect escaping.

---

### #6 — Incomplete multi-character sanitization
**`tests/editor-handoff.test.js:413` · warning · test-only**

This is the same assertion as #8, flagged because stripping multi-character script tags can reconstruct unsafe text.

**Change:** Same as #8: delete the regex transformation and validate the parsed output DOM instead.

**Tests:** Assert zero `script` elements and retain exact escaped-output checks.

---

### #5 — Incomplete multi-character sanitization
**`src/lib/storeHistory.js:76-78` · warning**

`lines()` strips tags with `/<[^>]*>/g` and then decodes entities. That ordering can turn encoded text into tag-like strings after filtering, and the regex cannot reliably parse malformed HTML.

**Change:** Replace the regex-based HTML-to-text conversion with a real parser. Prefer replacing the surrounding `cell()` and row-extraction regexes too, rather than fixing only this line:

- Parse the table/fragment with `parse5` or equivalent.
- Select `tr.wallet_table_row` and `td.wht_*` structurally.
- Extract text nodes, mapping `<br>` and block elements to line breaks.
- Decode entities exactly once through the parser.

**Tests:** Add uppercase tags, malformed/nested tags, comments, `>` inside attributes, encoded angle brackets, and entity-heavy item names.

---

### #4 — Incomplete multi-character sanitization
**`src/lib/inventory.js:158-160` · warning**

`plain()` removes tags with a regex before decoding a small entity set. It is used for Steam description/caption parsing, so this is primarily robustness and parser correctness rather than a demonstrated XSS path.

**Change:** Use the same shared HTML-to-text helper proposed for #5. Parse the fragment, collect text content, preserve spacing around `<br>`, and collapse whitespace.

**Tests:** Exercise sticker/patch/charm caption fallback with malformed markup, nested tags, uppercase tags, comments, and encoded characters.

---

### #3 — Incomplete URL substring sanitization
**`docs/share/index.html:684` · warning**

`location.hostname.endsWith('github.io')` accepts hosts such as `evilgithub.io` and `github.io.evil.example`. This affects generated share links rather than performing a redirect, but it is still incorrect host validation.

**Change:** Compare against the exact deployed GitHub Pages hostname, preferably an explicit allowlist. If subdomains are genuinely required, use a dot-boundary check: `hostname === 'github.io' || hostname.endsWith('.github.io')`.

**Tests:** Cover the real host, lookalike suffixes, prefix tricks, and localhost.

---

### #2 — Client-side cross-site scripting
**`docs/share/index.html:619` · error**

`logo.src = fileUrl(theme.art)` is flagged because `theme.art` originates in shared data. The current `FILE` regex and fixed hosts make this look like a likely false positive, and an image `src` is not normally a script-execution sink.

**Change:** Harden `fileUrl()` so it returns a validated `URL` rather than concatenating strings:

- Construct with `new URL(...)`.
- Require `https:` in production.
- Allow only explicit origins such as `files.catbox.moe` and `qu.ax`.
- Permit HTTP only for explicit local-development hosts.
- Assign the validated `.href` to `src`.

**Tests:** Reject `javascript:`, `data:`, protocol-relative URLs, lookalike hosts, and unexpected ports. If CodeQL still flags the image assignment after validation, dismiss it with the data-flow evidence.

---

### #1 — Client-side URL redirect
**`docs/share/index.html:619` · error**

Same sink as #2, but CodeQL interprets it as an unvalidated URL redirect. Again, the current validation makes this likely a false positive.

**Change:** Use the same final URL/origin validation in `fileUrl()` described for #2. This centralizes the security boundary instead of relying on every caller to remember the filename regex.

**Tests:** Share the URL-validation tests with #2.

---

## Suggested implementation order

1. **#12** — tighten credential attachment.
2. **#1, #2, #3** — centralize exact URL/host validation.
3. **#11** — remove data-to-code generation in the screenshot tooling.
4. **#4, #5** — introduce one shared parser-backed HTML-to-text helper.
5. **#7** — formalize and test FFmpeg path quoting.
6. **#6, #8, #9, #10** — clean up test-only regex handling, preferably using the same HTML parser.

I would avoid simply adding case-insensitive flags to the flagged HTML regexes; that would silence the immediate warnings while keeping the underlying parser fragility.
