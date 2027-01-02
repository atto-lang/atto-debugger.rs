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

Both compilers can compile a program so that the recording says which statement
spawned, sent or failed, and why it failed:

```
# atto-source.llvm
atto-llvm --emit-debug-nominal-object-v1 failures.atto failures.atto sites.json -o GUEST.o
# or atto-source.cranelift
orescranelift emit-debug-nominal-object-v1 failures.atto failures.atto sites.json > GUEST.o

# link and run as above
atto-debugger actor-timeline --sites sites.json < events.tsv
```

```
6	main	send 5 to Fragile#1, never received	failures.atto:16:50
25	Fragile#1	failed: panic!	failures.atto:10:25
```

The recording names the map it needs by digest. A map of another program, or one
that was changed, is refused. After a hot upgrade, give one `--sites` for each
version.

## The exact build, and AttoIndex

A recording names the file of the program by digest. `actor-capture` uses that to
turn it into [atto-debug-event-v1](EVENT_V1.md), where every event names its
build, and into the map from its probes to the sites of an
[AttoIndex](https://github.com/atto-lang/atto-index.rs):

```
atto-index update . --attoc orescranelift
atto-index site-pins failures.atto > pins.json
atto-debugger actor-capture NAME OUT/build-receipt.json sites.json pins.json probes.tsv \
  < events.tsv > capture.tsv
```

`atto-llvm` writes no index facts yet. Index its programs with `orescranelift`, as
above: both compilers give a statement the same key and position.

`NAME` is yours: it tells instances of the program apart. One run is one boot. In
`probes.tsv`, each row is a probe number, the file and the site key, which
AttoIndex and AttoCoverage use too. A receive, a restart and an end happen between
statements, so they name the function, for example `Counter.receive/1`. These rows
follow the statements. An actor whose `receive` has no statement has no such row.

It writes nothing unless everything belongs together: the recording and the
program of the build receipt, the receipt and the object of the compiler's map, the
map and the statements of the recording, and the index and the source of the map.
Every site must be in the index.

After a hot upgrade, add the same three files for each code image that the program
loaded, in the order of the `(image N)` in the timeline:

```
atto-debugger actor-capture NAME OUT/build-receipt.json \
  v1.map.json v1.pins.json v1.probes.tsv v2.map.json v2.pins.json v2.probes.tsv \
  < events.tsv > capture.tsv
```

Each version is another build, so its events are a stream of their own: its boot
ends in the number of the image, as in `-2`. All streams of a run count with the same
sequence numbers, so what looks like a gap in one is in another. Keep the pins of each
version when you make them, because the index only has the newest source. A loaded
image has no build receipt: it is the digest of its statements that ties it to its map.

A `catch` names the statement that caught;
the stream has no place for the one where the failure began. Nor does it say which
message a `suspend` belongs to. A database that an older atto-debugger made refuses a
stream with a kind that it did not know, such as `catch` or `suspend`: use a new one.
The limit is 10,000 events and 1 MiB.

## Reading the output

- An actor is shown as `NAME#NUMBER`. `main` stands for everything that is no
  general actor.
- Each actor keeps only its last 256 events. If some were dropped, `7+` means at
  least 7 and `?` means unknown. `complete=true` means that nothing was dropped.
- `failed` names a reason and a statement if atto-source.cranelift compiled the
  program for debugging: `uncaught throw!`, `uncaught raise!`, `panic!`,
  `integer overflow`, `division by zero`, `shift count out of range`,
  `index out of bounds`, or `unclassified`, such as calls that are nested too
  deeply. It is where the failure began, also in a function that the actor
  called. Otherwise nobody noted it. A failure of `main` is shown in the same way,
  and the actors that it ended follow as `cancelled`. Older runtimes do not
  record it.
- `caught: integer overflow from FILE:LINE:COLUMN` is a failure that the program went
  on from, in a `catch` or after `trap!`. The first place is where it began, and the
  one at the end of the line is the `try` or the `trap!`. It does not count as a
  failure. Only a program that atto-source.cranelift compiled for debugging says
  this, with a runtime that writes version 4 of the format.
- `waits in receive 0` and `goes on in receive 0` are the start and the end of a wait
  while the actor handles message 0. Other messages can come in between. Without
  `in receive`, a hook or `main` waits. `never went on` is a wait that was given up, for
  example because its actor restarted or ended. An actor that failed or ends can go on
  only to run its cleanup. The place is the statement with the `await`, if
  atto-source.cranelift compiled the program for debugging. This needs a runtime that
  writes version 5 of the format. Tasks inside actors are not recorded.
- An actor can have mail before its `spawn`: a reserved slot takes messages.
- `(image 2)` follows an event of an actor that ran a newer version of its code.

A file that breaks a promise of the format is refused as a whole: a missing or
repeated line, a message that was received before it was sent, an actor that
runs before its spawn or continues after its end. This finds damaged files. It does not prove who wrote
a file.

The format is defined in atto-source.llvm, `docs/ACTOR_EVENTS_V1.md`.
