# OIOF over OPCP

Draft 5, 2026-12-29. How [OIOF](../format.md) travels over [OPCP](https://github.com/open-program-communication-protocol/opcp).

A client receives or sends the data of a port through a **link**. Everything is an OPCP operation:

| Operation | Offered by | Purpose |
|---|---|---|
| `port_list` | program | Gives the ports. |
| `port_connect` | program | Opens a link with a port. |
| `port_put` | program and client | Delivers data. |
| `port_close` | program and client | Ends a link. |
| `port_hold` | program | Tells that a party has ended. |

The program declares `port_list` in its manifest: that is how it is known which programs have ports. The client publishes an instance, at which it receives `port_put` and `port_close`.

## `port_list`

It has `version`, the one of OIOF that the client uses. It answers `ports`, the ports there are at that moment, or, if it does not admit that version, `versions`, those it admits. To know whether the ports have changed, the client calls it again.

## `port_connect`

It has `version`; `port`, the name of the port; `link`, a random UUID that identifies the link; and `to`, the instance of the client.

```json
{"version": 1, "link": "3f0c8a52-6d1e-4b7a-9c35-e2a41f7d8b06", "port": "temperature", "to": {"program": "org.example.Viewer", "instance": "k3m7q2xa"}}
```

The answer, empty, says that the link is open and that the client can send. The client admits data from the moment it calls. If the program can determine who calls and it is not the one in `to`, it answers `denied`.

## `port_put`

It has `link`; `items`, the data, from the oldest to the most recent, and in `state`, one; and `attachments`, their bytes. `data`, in each piece of data, is the position of its bytes in `attachments`.

```json
{"link": "3f0c8a52-6d1e-4b7a-9c35-e2a41f7d8b06",
 "items": [{"time": 5310000, "data": 0}],
 "attachments": [{"media_type": "application/octet-stream", "data": 0}]}
```

- Each attachment is an OPCP content item with `media_type` `application/octet-stream` and its bytes in `data` or in `handle`. A `handle` is a file or memory of a fixed size, and the data is all of its content.
- Every receiver admits 16 MiB in `data` and 253 `handle` of any size. What does not fit in `data` goes in `handle`, if the system has them.
- The answer, empty, says that the receiver has finished reading. Until the answer or an error comes, the sender does not change those bytes nor sends another `port_put` through that link.
- A `port_put` without an answer does not delay those of other links: the receiver serves them at the same time.

If it fails with `unknown_link`, the link has ended. With any other error, the sender of `samples` takes those samples as discarded and goes on, and that of a `state` sends the current value. The sender ends the link with `failed` if that second delivery fails too, if one of `events` fails or if a piece of data does not fit.

## `port_close`

It has `link` and `reason`:

| `reason` | Cause |
|---|---|
| `done` | The party that sends it does not need the link any more. |
| `exiting` | The party that sends it is ending. |
| `replaced` | The port admits no more links, and another takes its place. |
| `port_removed` | The port is gone. |
| `overflow` | Events were lost: the sender cannot keep more. |
| `failed` | A piece of data could not be delivered and it cannot go on. |

The sender that sends `done` or `exiting` has delivered all the events, or the last value, before. With any other `reason`, including an unknown one, and if the link ends without `port_close`, something can be missing.

## `port_hold`

The client calls it with `to` when it opens its first link with a program, and it stays pending while it has any. There is one per client, not per link. If the channel is cut, the other party has ended, and with it all the links between the two. The program answers it, empty, when none is left; if meanwhile the client has opened another, it calls again. If it does not come within 5 seconds after `port_connect`, the program takes the link as ended.

A call that does not reach the instance of the other party also ends those links.

## Errors

Besides those of OPCP:

| Code | Cause |
|---|---|
| `unsupported_port_version` | The program does not admit the version of `port_connect`. |
| `unknown_port` | The port does not exist. |
| `unknown_link` | The link does not exist or has ended. |
| `busy` | The port admits no more links. |

`invalid` includes data that does not meet the definition of the `type`.
