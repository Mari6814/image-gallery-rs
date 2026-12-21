# image-gallery

A tiny self-hosted image gallery: one Rust binary, one JSON file, no build step
for the frontend. Embedded HTML/CSS/JS is served by [axum](https://github.com/tokio-rs/axum).

## Run

```sh
cargo run --release -- [WORKSPACE]
```

`WORKSPACE` is the directory to show; it defaults to the current directory.

```sh
# defaults: workspace = pwd, database = ./gallery.json, http://127.0.0.1:8080
cargo run --release

# point at another folder and database
cargo run --release -- /tmp/sample-workspace --db /tmp/sample-workspace/gallery.json

# just a port, or a full address
cargo run --release -- --addr 8080
cargo run --release -- --addr 0.0.0.0:9000
```

| Flag | Default | Meaning |
| --- | --- | --- |
| `WORKSPACE` (positional) | `pwd` | Directory containing the images |
| `--db <PATH>` (alias `--config`) | `./gallery.json` | The single JSON database |
| `--addr <ADDR>` | `127.0.0.1:8080` | Listen address |
| `--cache <DIR>` | `$TMPDIR/image-gallery-thumbs` | Thumbnail cache |
| `--depth <N>` | `3` | How many directory levels below the workspace to scan |

### Querying from the CLI

`find` prints matching paths (one per line) to stdout and exits, so it composes
with other tools. It uses the same filter language as the web UI.

```sh
# every image, relative to the workspace
image-gallery find /tmp/sample-workspace --db /tmp/sample-workspace/gallery.json

# liked images only
image-gallery find --liked

# not liked yet, with absolute paths
image-gallery find --not-liked --absolute

# search by tag, path or filename (with negation) and a like range
image-gallery find --search '#night -#blurry /city' --min-likes 2

# ...and act on the matches, keeping the JSON database in sync
image-gallery find --search '/nature' --mv /tmp/favorites --verbose
image-gallery find --disliked --rm --interactive
image-gallery find --search '@IMG_0001' --rename sunset.jpg --dry-run
```

`find` options: `--liked`, `--not-liked` (alias `--unliked`, zero or negative),
`--disliked`, `--min-likes N`, `--max-likes N` (both accept negatives),
`--search QUERY` (`-s`), `--absolute`, plus the shared `WORKSPACE`, `--db` and
`--depth`.

Actions (mutually exclusive): `--rm`, `--mv DEST` (a directory, or a file path
when exactly one image matches), `--rename NAME` (single match only).
Modifiers: `--verbose`/`-v` prints each operation, `--interactive`/`-i` asks
before each one (`y` yes, `a` all, `q` quit), `--dry-run`/`-n` only prints the
plan. Moving or renaming updates the database key; deleting removes the entry;
moving outside the workspace drops it. `--mv` into a directory refuses to
overwrite a file that another match in the same run would also target.

## What it does

- **Chunked overview** – the grid fetches 24 images per page and loads the next
  page as you scroll. Thumbnails are generated on demand (JPEG, max 640 px),
  cached on disk, and requested through `srcset` at 320/640 px. Only the
  visible part of a large workspace is ever transferred.
- **Virtualized grid** – the page keeps a fixed pool of tile elements and
  reuses them as you scroll; images that leave the viewport are released. A
  300-image workspace still uses the same handful of `<img>` elements.
- **Filtering** – the filter box understands `#tag`, `/location`, `@filename`
  and bare words (matched against all three). Terms are ANDed, and a leading
  `-` negates one, e.g. `#night -#blurry /city`. `#liked` and `#disliked` are
  implied tags backed by the like counter, and existing tags are suggested
  while you type.
- **Detail view** – click a tile for the full image, its name, its path
  relative to the workspace, tags and the like counter.
- **Fullscreen view** – just the image, no overlay. It starts an automatic
  slideshow; left/right step through images.
- **Likes** – a priority counter. You are the only user, so an image can be
  liked as many times as you want; the broken-heart button in the detail view
  removes a like, and the count may go negative (a dislike). Sorting by
  priority puts the most-liked first.
- **Tags** – add and remove free-form tags per image, or switch the overview
  into select mode and tag several images at once.
- **One JSON database** – likes and tags are stored in a single file and every
  mutation is written atomically (temp file + rename).

## Keyboard

| Key | Action |
| --- | --- |
| `←` / `→` | Previous / next image |
| `f` | Fullscreen (from the detail view) |
| `space` | Pause / resume the slideshow (fullscreen) |
| `l` | Like the current image |
| `#`, `/`, `@` | Jump into the filter box, starting a tag, path or name search |
| `Esc` | Close the detail view / leave fullscreen / leave select mode |

## JSON database

```json
{
  "version": 1,
  "images": {
    "city/skyline.jpg": { "likes": 3, "tags": ["night"] }
  }
}
```

Images are keyed by their path relative to the workspace, so the database
survives moving the workspace around. The running server reloads the file
whenever another process (for example the `find` CLI moving or deleting an
image) changes it, so a page reload always shows the current state.

## HTTP API

```
GET    /api/overview?offset=0&limit=24&sort=new|name|likes&q=%23night
GET    /api/image?id=<path>
POST   /api/like?id=<path>
POST   /api/unlike?id=<path>
POST   /api/tags?id=<path>        {"tag": "night"}
POST   /api/tags/bulk             {"ids": ["a.jpg", "b.jpg"], "tag": "night"}
DELETE /api/tags?id=<path>&tag=night
GET    /img/<path>               original file (ETag revalidation)
GET    /thumb/<path>?w=320       cached JPEG thumbnail
```

Only files inside the workspace with an image extension are reachable;
`..`, absolute paths and escaping symlinks are rejected.

## Supported formats

`jpg`, `jpeg`, `png`, `gif`, `webp`, `bmp` are decoded for thumbnails. `avif`
and `svg` are listed and served at full size (the original is sent when a
thumbnail cannot be decoded).

## Tests

```sh
cargo test
```
