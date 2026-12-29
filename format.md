# OIOF

*Open Input/Output Format*. Draft 17, 2026-12-29. Version 1.

## Goal

**That a client is written once and can exchange live data with any program, because all of them declare it and move it in the same way.**

OIOF defines how a program declares its inputs and outputs, what each piece of data carries and what is delivered. What the data means is defined by each `type`, and how it travels, by each transport.

## Ports

A **program** declares its inputs and outputs, its **ports**, in JSON. Data goes through each of them in one direction only, from a **sender** to a **receiver**: one is the program, and the other the **client**.

| Field | Meaning |
|---|---|
| `name` | Name, unique in the program. It always designates the same port, also from one run to another. |
| `direction` | Where the data goes, seen from the program: `in` if it receives it, `out` if it gives it. |
| `kind` | What is delivered: `state`, `events` or `samples`. |
| `type` | What the data is: the URL of its definition. |
| `params` | Optional. Values that the definition of the `type` asks for to use the port. |

```json
[
  {"name": "temperature", "direction": "out", "kind": "state", "type": "https://example.org/types/celsius"},
  {"name": "vibration", "direction": "out", "kind": "samples", "type": "https://example.org/types/acceleration", "params": {"rate": 1000}},
  {"name": "commands", "direction": "in", "kind": "events", "type": "https://example.org/types/motor-command"}
]
```

- The fields of a port do not change while the program runs.
- Moving data does not require knowing its `type`: a client can record it, or take it to another program, without interpreting it.
- A program that gives the same data in two forms offers two ports.

## Delivery

| `kind` | What is delivered | If the receiver is slower | Examples |
|---|---|---|---|
| `state` | the current value, whole | The new value replaces the one that waits. | temperature (`out`), image of a program (`out`) |
| `events` | all of them, in order | They accumulate. If any is lost, the receiver knows. | keys and clicks (`in`), text that an agent writes (`out`) |
| `samples` | the samples, in order | They accumulate, and the sender can discard the oldest when they would come late. | vibration of a motor (`out`), voice that an assistant listens to (`in`) |

- **At the start**, the sender of a `state` sends the current value, if it has one. Until one comes, the receiver assumes none. In `events` and `samples`, what happens from that moment on is delivered; in `events`, preceded by what is needed to understand it, if the definition of the `type` asks for it.
- **Order** is guaranteed within each port, not between ports. Data whose relative order matters goes through the same port.

## Data

Each piece of data carries:

| Field | In | Meaning |
|---|---|---|
| `time` | all | When the data is from (in `samples`, the first sample): an integer in microseconds of a monotonic clock of the sender. |
| `data` | all | Its bytes, as the `type` defines them. |
| `position` | `samples` | Number of the first sample, counting from the start of the delivery, including those discarded. |
| `count` | `samples` | How many samples it has. |
| `independent` | `samples` | `true` if it can be read without the data before it. |

- Each party uses a single clock for all its ports. Those of two different parties are not comparable.
- If `position` is not the previous one plus its `count`, the samples in between are missing. The first piece of data, and the first one after a gap, are independent.

## Definition of a `type`

The URL of a `type` identifies it, is compared character by character, and leads to its definition, which says:

1. **What the data means.**
2. **Its bytes**, in a single form.
3. **Its `params`**, if it has any.
4. **What counts as a sample**, if it is used in `samples`.
5. **What the delivery starts with**, if its events depend on earlier ones.
6. **How to split** into several events what does not fit in one delivery, if there can be such a thing.

A published definition only admits additions that a program written for the previous one already ignores, and that do not change the meaning of the rest. Any other change is another `type`.

## Evolution

Fields can be added without changing the version, and unknown ones are ignored. The meaning of what exists, and the values of `direction` and `kind`, do not change.
