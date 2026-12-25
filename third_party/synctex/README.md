# SyncTeX parser

The client side parser of [SyncTeX](https://github.com/jlaurens/synctex)
by Jérôme Laurens, version 1.31, under the MIT-style license in
[LICENSE](LICENSE).

This copy comes from the `ext/synctex` folder of
[SumatraPDF](https://github.com/sumatrapdfreader/sumatrapdf),
which adds two fixes to the upstream code, marked `SumatraPDF:` in
`synctex_parser.c`:

- numbers are parsed without switching the C locale, which the upstream code
  did in a way that left other threads in the wrong locale;
- a viewer does not rename the user's `.synctex` files.

texpeek adds three changes of its own, marked `texpeek:` in
`synctex_parser.c` and `synctex_parser.h`:

- `__synctex_replace_ref`: a form reference (`f` record) that is the first
  child of its box was freed but left in the tree, so freeing the scanner
  freed it again and queries read freed memory. pdfTeX writes such
  references when `\pdfrefxform` comes first in a vertical list;
- `_synctex_post_process_proxy` no longer reads through a missing parent,
  which a damaged file could cause;
- `synctex_display_query_tag` asks for a line of the input with a given tag.
  The upstream `synctex_display_query` looks the input up by name and finds
  only its first reading, so a file read twice (an `\input` used in two
  places) could not be found in its second reading. texpeek picks the tags
  itself, by comparing paths (see `input_tags` in `src/synctex.rs`).

Otherwise `synctex_parser.c` and `synctex_parser_utils.c` are compiled as
they are. texpeek does not link zlib: `csrc/zlib.h` maps the few `gz*` functions the parser
calls to texpeek's own, which serve a file that texpeek has already read and
decompressed (see `src/synctex.rs`). The parser therefore never sees a real
file name, so names in any language work on every platform.
