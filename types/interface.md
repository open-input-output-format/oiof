# Interface types

Draft 12, 2026-12-29.

## Goal

**That a client that shows and operates a program is written once and works for any that uses these types.**

They are types of [OIOF](../format.md). A program offers those it needs:

| `type` | `direction` | `kind` | Data |
|---|---|---|---|
| `https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#image` | `out` | `state` | what is seen |
| `https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#image-size` | `in` | `state` | the room there is to show it |
| `https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#input` | `in` | `events` | pointer and keyboard |
| `https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#cursor` | `out` | `state` | shape of the pointer |
| `https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#caret` | `out` | `state` | where text is being written |
| `https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#copy` | `out` | `events` | text that is copied |

`image-size`, `input`, `cursor` and `caret` have in `params` the field `image`, the name of the image port that they refer to. Except for the image, each piece of data is a JSON object in UTF-8, and unknown fields are ignored. A text that does not fit in one delivery is not sent.

```json
[
  {"name": "main", "direction": "out", "kind": "state", "type": "https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#image"},
  {"name": "main_size", "direction": "in", "kind": "state", "type": "https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#image-size", "params": {"image": "main"}},
  {"name": "main_input", "direction": "in", "kind": "events", "type": "https://github.com/open-input-output-format/oiof/blob/main/types/interface.md#input", "params": {"image": "main"}}
]
```

## `image`

A whole image: a header and then the pixels. The numbers of the header are little-endian.

| Byte | Type | Field | Meaning |
|---|---|---|---|
| 0 | u32 | `header` | Bytes of the header: where the pixels start. |
| 4 | u32 | `frame` | Number of the image, from 1. It grows with each one and is the same for all the clients of the port. |
| 8 | u32 | `width` | Width in pixels, from 1. |
| 12 | u32 | `height` | Height in pixels, from 1. |
| 16 | f32 | `scale` | Pixels per logical pixel. |
| 20 | u32 | `since` | The image against which the changes are given, or 0 if they are not given. |
| 24 | u32 | `top` | First row that changed since `since`. |
| 28 | u32 | `rows` | Number of rows that changed since `since`. |

- The pixels are `height` rows from top to bottom, without space between them, of `width` pixels of four bytes: blue, green, red and one that is not used, in sRGB.
- A client that has the image `since`, received in the same delivery and with the same size, can copy only the rows that changed.
- What the header has from byte 32 on is ignored.

### `image-size`

The room there is for the image: `width` and `height`, integers in pixels, from 1, and `scale`, pixels per logical pixel. If there is no room, it is not sent.

The program paints at that size, or at the closest one it admits. One of a fixed size does not offer this port. If the image comes in another size, the client scales it if needed, whole and without distorting it.

## `cursor`

`cursor`, the CSS name of the shape, such as `default`, `text` or `none`.

## `caret`

`area`, with `x`, `y`, `width` and `height` in pixels of the image, from its top left corner: where text is being written. Without `area`, no text is being written.

```json
{"area": {"x": 212, "y": 96.5, "width": 1, "height": 18}}
```

While there is an `area` and the keyboard belongs to the program, the client offers the input methods of the system next to it, and sends what they compose in `compose`. Without it, it does not offer them, and the keys are only keys.

## `copy`

`text`, which the client puts on the clipboard if at that moment its keyboard belongs to the program (see `focus`).

## `input`

| `type` | Fields | What happens |
|---|---|---|
| `move` | `frame`, `x`, `y` | The pointer moves. |
| `leave` | | The pointer leaves the image; when dragging, after the release. |
| `press`, `release` | `frame`, `x`, `y`, `button` | A button goes down or up: `left`, `middle`, `right`, `back` or `forward`. |
| `wheel` | `frame`, `x`, `y`, `dx`, `dy` | The wheel turns, in lines of text, with decimals if any, to the right and down. A notch is usually three. |
| `key_press`, `key_release` | `key`, `code` | A key goes down or up, with its names in W3C UI Events. |
| `text` | `text` | A text is typed. |
| `compose` | `text`, `caret` | An input method composes a text, which takes the place of the previous `compose`. `caret` is where the caret is in it, in Unicode characters. |
| `paste` | `text` | A text is pasted. |
| `focus` | `focused` | The keyboard starts or stops belonging to the program. |

```json
{"type": "press", "frame": 41, "x": 40, "y": 12, "button": "left", "ctrl": true}
{"type": "key_press", "key": "a", "code": "KeyA"}
{"type": "text", "text": "a"}
{"type": "compose", "text": "にほ", "caret": 2}
```

- `x` and `y` are pixels of the image `frame`, the one that was shown, from its top left corner. They can have decimals and, when dragging, fall outside of it.
- What is typed comes only in `text`, after the key if there is one, and without control characters: Enter, Tab and Backspace are only keys. A key with `ctrl`, `alt` or `meta` set to `true` produces no `text`. A key that is held repeats `key_press`.
- The keys that an input method uses are not sent. What it is composing comes in `compose`, and what results, in `text`; an empty `compose` says that nothing is being composed any more, and so do `text` and losing the keyboard.
- The keys that ask to paste are sent too, before `paste`, and the program decides which of the two it uses.
- Pointer and key events have `shift`, `ctrl`, `alt` and `meta` set to `true` when they are held. The one used to type a character, such as AltGr, or Option on macOS, is not set for that key.
- The keyboard does not belong to the program until `focus` comes. When it stops belonging to it, and when the delivery ends, the program takes all the buttons and keys as released.
- Events with an unknown `type` or `button` are ignored.
