# Sound type

Draft 1, 2026-12-29.

A type of [OIOF](../format.md): `https://github.com/open-input-output-format/oiof/blob/main/types/sound.md#sound`, in `samples`, of either `direction`. A program gives its sound through an `out` port, and listens through an `in` one.

```json
{"name": "sound", "direction": "out", "kind": "samples", "type": "https://github.com/open-input-output-format/oiof/blob/main/types/sound.md#sound", "params": {"rate": 48000, "channels": 2}}
```

## `sound`

- `params` has `rate`, samples per second, and `channels`, both integers from 1. With two channels, the first is the left one.
- A sample is the values of all the channels at one instant, one after another. Each value is a 32-bit floating point number, little-endian, between -1 and 1; those outside are clipped.
- All the data is `independent`.
- While a client is connected to an `out` port, the program does not also play that sound by itself.
