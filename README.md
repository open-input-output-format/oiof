# OIOF

*Open Input/Output Format*: a common way for programs to declare their live inputs and outputs and to deliver them, so that a client is written once and works with any program that uses it.

> [!WARNING]
> Early draft. Anything may change, including the history of this repository.

A program says what it gives and what it takes: its image, its sound, the pointer and the keyboard, a temperature, a stream of commands. A client connects to what it wants, and gets it as the program declared it: the last value, every event in order, or samples that can be discarded if they come late.

| | |
|---|---|
| [`format.md`](format.md) | The format: how inputs and outputs are declared, what each piece of data carries and what is delivered. |
| [`types/`](types) | What the data means. [`interface.md`](types/interface.md): the image of a program, its pointer, its keyboard and its text. [`sound.md`](types/sound.md): sound. |
| [`transports/`](transports) | How it travels. [`opcp.md`](transports/opcp.md): over [OPCP](https://github.com/open-program-communication-protocol/opcp). |
| [`library/`](library) | An implementation in Rust, for Linux, with a C interface. |

## When to use something else

| | What it is for | When it is the better choice |
|---|---|---|
| **Wayland** | windows of programs on a desktop | The program has its own window. To show it inside another one, that one has to be a compositor. |
| **PipeWire** | audio and video between programs, through a service of the system | What is needed is routing audio or video on a Linux desktop. |
| **VNC** | the screen, pointer and keyboard of another computer | The program is on another computer. |

OIOF is for programs of the same computer that exchange several kinds of live data, their own included, directly and without a service in between.

## Limits

- Images are in the memory of the processor. A program that paints on the graphics card has to bring each one from there.
- The library is only for Linux.
- The programs that use it today are by the author of the format.

## The library

| Crate | |
|---|---|
| `oiof` | the format |
| `oiof-interface` | the types |
| `oiof-opcp` | the format over OPCP, with a sensor, a watcher of any port and a cable between two programs |
| `oiof-viewing` | a program that can be seen, heard and used (`program`), and its viewer (`viewer`) |
| `oiof-ui-c` | the side of the program, for C: [`oiof_ui.h`](library/crates/oiof-ui-c/include/oiof_ui.h) |
| `oiof-window` | a window that shows any program |

```toml
oiof-viewing = { git = "https://github.com/open-input-output-format/oiof", rev = "…" }
```

License: [Apache 2.0](LICENSE).
