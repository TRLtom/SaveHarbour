# Art brief

For a designer or an image model. One idea, recognisable at 120×45 pixels.

## Idea

A harbour at dusk: two curved breakwaters shelter one small, lit marker (the save).
The breakwaters nearly close into a ring. Calm and solid; no storm, no rescue.

Avoid: floppy disks, cloud icons, shields and padlocks, controllers, real devices,
game art, Valve or Steam marks, other products' look, text other than the name.

## Palette

| Use | Colour |
|---|---|
| Deep water, background | `#0E1B2A` |
| Mid water | `#1E3A52` |
| Breakwaters | `#8FB8DE` |
| Marker, the only warm colour | `#E0B060` |
| Wordmark | `#F2F5F8` |

Wordmark to background is above 7:1. Check the marker against mid water in greyscale.

## Logo

- Mark: the two arcs and the marker, flat, at most three shapes. Must work in one
  colour and at 16 pixels.
- Wordmark: "SaveHarbour", one word, capital S and H, sans serif, medium weight.
  UK spelling. `[TOM]` choose a typeface whose licence covers logo use.
- Deliver SVG, plus transparent PNG.

## Sizes

From Valve's asset documentation, read through search results on 2026-11-25. `[TOM]`
download the current templates from Steamworks before drawing; they win.

| Asset | Pixels | Composition |
|---|---|---|
| Header capsule | 920×430 | Mark left, wordmark right |
| Small capsule | 462×174 | Wordmark fills the width; check at 184×69 and 120×45 |
| Main capsule | 1232×706 | Full harbour, wordmark lower third |
| Vertical capsule | 748×896 | Mark above wordmark |
| Library capsule | 600×900 | As vertical; check at 300×450 |
| Library header | 920×430 | As header |
| Library hero | 3840×1240 | Scene only, no text or logo; centre may be cropped |
| Library logo | 1280 wide and/or 720 high | Transparent PNG |
| App icon | 184×184 | Mark only |
| Shortcut icon | 256×256 | Mark only, transparent |
| Screenshots | 1920×1080 or larger, 16:9, at least five | Real product only |
| Decky store image | `[TOM]` confirm size | Mark and wordmark; `plugin.json` `image` is empty |

Store capsules carry the name and artwork only: no prices, quotes, awards or
"new". Keep everything that matters within the middle 85%.

## Prompt for an image model

> Flat vector illustration, dusk harbour seen from above at a low angle, two pale
> blue curved stone breakwaters almost forming a ring, one small warm amber light
> floating in the still water between them, deep navy water, large areas of empty
> space on the right, minimal shapes, soft gradient, no text, no people, no ships,
> no logos.

Set the wordmark by hand. `[TOM]` AI-made art has to be declared in the Steam
content survey; decide whether to use it.

## Done when

- The name can be read at 120×45, and the mark recognised at 16 pixels.
- It still reads in greyscale, next to ten other capsules.
- Sources, font licence and rights are handed over in writing.
