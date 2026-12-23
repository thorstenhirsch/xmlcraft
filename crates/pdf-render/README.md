# xmlcraft-pdf-render

One page of a PDF as pixels (RGBA, on white), within limits: what the preview of an invoice PDF draws, and what the `pdf_render_page`
tool writes as a PNG. It draws with `hayro` through craft-libs' `craft-pdf` (its `raster` feature).

- **Layer:** L4. No UI, no threads and no I/O: it compiles for the web. A caller that must not wait renders on a thread of its own
  (`STACK_BYTES`) and sets the `cancel` flag when it gives up.
- **API:** `render(bytes, &Request::new(page, Scale::Dpi(96.0)), cancel) -> Result<Page, Error>` and `png(&page)`.

## Limits

| What | At most |
|---|---|
| The file | 64 MiB |
| Pages of a file | 2,000 |
| A side of a page | 1 to 14,400 points (the PDF specification's own limit) |
| A picture | 4,096 pixels a side, 12,000,000 pixels |
| The resolution asked | 1,200 dpi |
| A decoded stream, image | 64 MiB, 256 MiB and 64,000,000 pixels |

A scale that passes a limit of the picture is made smaller and the picture says so (`Page::limited`); a page or a file that passes one is
an `Error`. A panic inside the renderer is `Error::Internal`. What is missing from a picture is in `Page::notes` (an image that could
not be decoded, a font that could not be used, cut content, a file with no end marker).

## The renderer and what it compiles in

The renderer is taken from craft-libs at the revision of the other craft-libs crates (`[patch.crates-io]` in the root `Cargo.toml`), with
PdfCraft's patches against hostile files. It compiles in:

- the 14 BSD-3 Foxit standard fonts, the Adobe CMaps (BSD-3) and the CC0 CGATS colour profile: the assets the owner approved for this
  renderer on 2026-12-22;
- two more CC0 colour profiles, `ProPhoto-v2-micro.icc` and `LAB.icc`, from `hayro-jpeg2000` (crates.io), which the renderer always
  builds (approved on 2026-12-23);
- Rust tables of glyph names, encodings and font metrics, the metrics from Adobe's Core 14 AFM files (approved on 2026-12-23; `NOTICE`
  keeps Adobe's notice).

The files are listed in `ATTRIBUTION.toml`. `cargo xtask assets` only checks what is listed, so a new revision means looking again at
what it compiles in (`include_bytes!`).

## What is not done

It draws; it does not extract text, follow links or print. A file that is cut off or damaged is shown as far as the renderer can rebuild
it, and only a missing end marker is noticed. Time is not limited here: the caller's thread is.
