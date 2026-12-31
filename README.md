# image-gallery

A tiny self-hosted image gallery: one Rust binary, one JSON file, no build step
for the frontend. I created this, because I needed to check images over
a couple of servers and the usual web page that comes with most servers (like
PHP) was not enough for me. It has some weird details I needed like "likes" as
well as "dislikes" that, since I am alone, can use multiple times on purpose.
This is not a system to manage the files on disk, it is just there to show them
regardless of directory structure.
![image-gallery screenshot](assets/screenshot.png)

## Run

Install the binary from [crates.io](https://crates.io/crates/image-gallery):

```sh
cargo install image-gallery
```

Then launch `image-gallery` to start a small server that serves all images from
your PWD via a basic frontend in the browser.

```sh
# defaults: workspace = pwd, database = ./gallery.json, http://127.0.0.1:8080
image-gallery

# point at another folder and database
image-gallery /tmp/sample-workspace --db /tmp/sample-workspace/gallery.json

# just a port, or a full address
image-gallery --addr 8080
image-gallery --addr 0.0.0.0:9000
```

| Flag | Default | Meaning |
| --- | --- | --- |
| `WORKSPACE` (positional) | `pwd` | Directory containing the images |
| `--db <PATH>` (alias `--config`) | `./gallery.json` | The single JSON database |
| `--addr <ADDR>` | `127.0.0.1:8080` | Listen address |
| `--cache <DIR>` | `$TMPDIR/image-gallery-thumbs` | Thumbnail cache |
| `--depth <N>` | `3` | How many directory levels below the workspace to scan |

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

Since its only me, it stores data in a PWD local JSON database for simplicity.

```json
{
  "version": 1,
  "images": {
    "city/skyline.jpg": { "likes": 3, "tags": ["night"] }
  }
}
```

## HTTP API

The frontend has access to this API.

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

`/thumb`s are generated and cached in your `--cache` dir which defaults to
`/tmp/image-gallery-...`.

## Supported formats

`jpg`, `jpeg`, `png`, `gif`, `webp`, `bmp` are decoded for thumbnails. `avif`
and `svg` are listed and served at full size (the original is sent when a
thumbnail cannot be decoded).

## Tests

```sh
cargo test
```
