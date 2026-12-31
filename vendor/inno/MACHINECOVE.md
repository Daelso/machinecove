# A copy of `inno`

From <https://github.com/russellbanks/inno>, folder `core`, commit `bda3b50b30b81a7e4d615faf6d3311b4f349bc00` (2026-12-31).
Licence: MIT or Apache-2.0, see the two licence files. Its tests, which download installers, are left out.

It is a copy because MachineCove needs what no release has yet. Every change in the source is marked `MachineCove:`.

1. `Cargo.toml` stands alone, and `rustfmt.toml` keeps `cargo fmt --all` away from this folder.
2. `File::condition` and `Directory::condition`: the conditions were read and thrown away. GOG keeps the names of files in them.
   The unfinished pull request 171 (0BSD) proposes the same for `File`. The same goes for `windows`, the versions of Windows a file is for.
3. `Inno::slice_paths`: which `.bin` files are in use, by the rule the library itself reads them by.
4. An LZMA dictionary above 1 GiB is an error (`check_dictionary_size`, used for the header streams and for LZMA1 and LZMA2 chunks).
5. A header stream that unpacks to more than 64 MB is an error (`read/stream.rs`). Each of the two streams has its own count.

When a release has all of this, the copy can go.
