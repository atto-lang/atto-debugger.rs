# What the actors of a native program did

Programs with general actors that were compiled with atto-source.llvm or
atto-source.cranelift can record what their actors did. This is available today
and needs no JIT, no agent and no open port: the program writes a file when it
ends, and these commands read it.

```
# in atto-source.llvm
ATTO_ACTOR_EVENTS=1 scripts/build-native-source-cli.sh GUEST.o OUT
OUT/native-cli --actor-events events.tsv --

atto-debugger actors < events.tsv              # one line for each actor
atto-debugger actor-timeline < events.tsv      # everything in order
atto-debugger actor-timeline 1 < events.tsv    # what Fragile#1 did, and what was done to it
```

The end of a timeline of an actor that fails on its fifth message:

```
6	main	send 5 to Fragile#1, never received
...
23	Fragile#1	receive 4
24	Fragile#1	spawn Sink#20
25	Fragile#1	failed
26	Fragile#1	stop
```

## Source positions

atto-source.cranelift can compile a program so that the recording says which
statement spawned or sent:

```
orescranelift emit-debug-nominal-object-v1 failures.atto failures.atto sites.json > GUEST.o
# link and run as above
atto-debugger actor-timeline --sites sites.json < events.tsv
```

```
6	main	send 5 to Fragile#1, never received	failures.atto:16:50
```

The recording names the map it needs by digest. A map of another program, or one
that was changed, is refused. After a hot upgrade, give one `--sites` for each
version. atto-source.llvm does not compile such programs yet.

## Reading the output

- An actor is shown as `NAME#NUMBER`. `main` stands for everything that is no
  general actor.
- Each actor keeps only its last 256 events. If some were dropped, `7+` means at
  least 7 and `?` means unknown. `complete=true` means that nothing was dropped.
- `failed` does not say why. The runtime does not know it yet.
- An actor can have mail before its `spawn`: a reserved slot takes messages.
- `(image 2)` follows an event of an actor that ran a newer version of its code.

A file that breaks a promise of the format is refused as a whole: a missing or
repeated line, a message that was received before it was sent, an actor that
runs before its spawn or continues after its end. This finds damaged files. It does not prove who wrote
a file.

The format is defined in atto-source.llvm, `docs/ACTOR_EVENTS_V1.md`. It is not
[atto-debug-event-v1](EVENT_V1.md), which also names the exact build. Joining
both needs the build's digests in the recording.
