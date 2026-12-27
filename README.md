# DCB Runtime

> [!WARNING]
> **Experimental.** Interfaces and behaviour may change without notice –
> not ready for production use yet.

**Turn a DCB Model into a running command API – backed by a real event store.**

Design your model in the [DCB Playground](https://github.com/dcb-events/dcb-playground),
export it, and serve it: every command becomes an HTTP endpoint with an
OpenAPI contract, decided against any event store that offers the
[DCB HTTP API](https://github.com/dcb-events/dcb-http-api) – itself, or
through a gateway, as there are for PostgreSQL, Axon Server,
EventSourcingDB, Tephra and UmaDB.

- **One binary, any model** – a generic WebAssembly component takes the
  model as data; no code generation, no glue code.
- **Any DCB event store** – the runtime knows one protocol and no store
  by name, so a new store needs no new runtime.
- **Same semantics as the playground** – the component _is_ the
  playground's evaluator, so the runtime cannot disagree with it.
- **Consistency built in** – DCB append conditions, automatic retries
  on concurrent writes, typed rejections.

## Not a public API

> [!CAUTION]
> This API is the core of your application – where commands are decided –
> not its edge. It knows nothing of users, sessions, authentication,
> authorization, rate limits, untrusted input or presentation: those
> belong to your application's adapters – a web UI, a public REST or
> GraphQL API, a message consumer – which call this API over a private
> network, in the sense of
> [ports and adapters](https://alistair.cockburn.us/hexagonal-architecture/).
> **Never expose it directly.**

The host says so on start when it listens beyond the machine it runs on,
and so does the contract – at the top of Swagger UI.

## Quick start

### With Docker

Nothing to install but Docker – the model fetched by URL, the events
kept in memory:

```bash
docker run --rm -p 127.0.0.1:8080:8080 ghcr.io/bwaidelich/dcb-runtime \
  serve https://raw.githubusercontent.com/dcb-events/dcb-playground/main/fixtures/course-simple.dcb.json --store memory://
```

Then try commands in Swagger UI at http://127.0.0.1:8080/docs. The events
are gone when the container stops; for a real store, see
[Event stores](#event-stores).

### With the binary

**1. Get the host.** Download it from the [releases](../../releases) –
Linux (x86_64, aarch64) and macOS (Apple Silicon), with `SHA256SUMS` –
and unpack it. No Node or Rust needed.

> [!TIP]
> macOS refuses the unsigned binary when a browser downloaded it:
> `xattr -d com.apple.quarantine dcb-runtime-host` lets it run.

<details>
<summary><b>Or build it from source</b></summary>

Needs Node 22+ and a Rust toolchain. From the repository root:

```bash
git submodule update --init
npm install
npm run build     # build/dcb-runtime.wasm
cargo build --release --manifest-path hosts/rust/Cargo.toml
```

The binary lands in `hosts/rust/target/release/dcb-runtime-host`.

</details>

**2. Get a model.** Export one from the playground as a `.dcb.json` file,
or take a fixture – or pass its `https://` URL, or the playground's
share link, to `serve` instead of a file:

```bash
curl -LO https://raw.githubusercontent.com/dcb-events/dcb-playground/main/fixtures/course-simple.dcb.json
```

**3. Serve the model** – with the events in memory for a first try, or
over one of the [event stores](#event-stores) below:

```bash
./dcb-runtime-host serve course-simple.dcb.json --store memory:// --with-docs
```

The first start compiles the component to native code, which takes a few
seconds; later starts are fast.

**4. Call it** – try commands in Swagger UI at http://127.0.0.1:8080/docs, or:

```bash
curl -X POST http://127.0.0.1:8080/commands/DefineCourse \
  -H 'content-type: application/json' -d '{"courseId":"c1","capacity":10}'
```

<details>
<summary><b>All options</b></summary>

| Option            | Environment variable | Default                   |                                                       |
| ----------------- | -------------------- | ------------------------- | ----------------------------------------------------- |
| `--store`         | `DCB_STORE`          | – (required)              | the [event store](#event-stores)                      |
| `--store-token`   | `DCB_STORE_TOKEN`    | none                      | the bearer token its API asks for; prefer the variable |
| `--listen`        | `DCB_LISTEN`         | `127.0.0.1:8080`          | the address to listen on                              |
| `--instances`     | `DCB_INSTANCES`      | number of CPUs            | commands decided at once, about 10 MB each            |
| `--store-timeout` | `DCB_STORE_TIMEOUT`  | `10s`                     | how long a store call may take before it is a failure |
| `--with-docs`     | `DCB_WITH_DOCS`      | off                       | serve Swagger UI at `/docs`                           |
| `--with-projections` | `DCB_WITH_PROJECTIONS` | off                  | serve [`GET /projections/…`](#querying-projections)   |
| `--wasm`          | `DCB_RUNTIME_WASM`   | built in                  | another runtime component to use                      |
| `--log`           | `DCB_LOG`            | `info`                    | what is logged to stderr, see below                   |
| `--log-format`    | `DCB_LOG_FORMAT`     | `text`                    | `text`, or `json` – one object per line               |

The model is a file or an `http(s)://` URL, fetched once on start; for
`serve`, `DCB_MODEL` names it, too. A playground share link works as
well – a model packed into it (`https://dcb.events/playground/#model=…`)
or the address of a file holding one (`…#url=…`). Quote it in a shell,
which would otherwise cut it at the `#` or `&`:

```bash
dcb-runtime-host serve 'https://dcb.events/playground/#model=H4sI…' --store memory://
```

`dcb-runtime-host run <model.dcb.json> <command> <args>` decides a single
command instead of serving, and prints the response body.

`--log info` logs every request – method, path, status, duration;
`--log debug` adds the bodies of request and response, and every call to
the event store: the query it read with, the events it appended and the
append condition, what came back and how long it took. `off`, `error`,
`warn` and `trace` work too, as does a filter by target – `http` or
`store` – such as `--log info,store=debug`.

Logs go to stderr, for whatever runs the host – Docker, systemd,
Kubernetes – to collect. Text is coloured on a terminal only (never with
`NO_COLOR` set); `--log-format json` writes one object per line, every
value a field of its own – a query, events and an append condition as
JSON text.

A model with a defective definition – a command that publishes nothing,
a reference that does not resolve – does not load; the error names each
one. The playground loads it anyway, and lists it among its advisories.

</details>

## Docker

The image `ghcr.io/bwaidelich/dcb-runtime` – Linux, amd64 and arm64,
tagged `X.Y.Z`, `X.Y` and `latest` – holds the host and runs `serve` by
default, configured by the [environment variables](#quick-start) above.
It sets:

- `DCB_LISTEN=0.0.0.0:8080`, to be reachable from outside the container;
- `DCB_WITH_DOCS=true`, Swagger UI at `/docs`;
- `XDG_CACHE_HOME=/cache`: the first start of a container compiles the
  component, which takes a few seconds; a volume there keeps the result
  (`-v dcb-cache:/cache`).

Publish the port on `127.0.0.1` (`-p 127.0.0.1:8080:8080`), not on every
interface as `-p 8080:8080` does – see [Not a public API](#not-a-public-api).

`localhost` inside the container is the container, not your machine: a
gateway running on your machine is at `host.docker.internal` (Docker
Desktop; on Linux add `--add-host=host.docker.internal:host-gateway`), or
run everything with Compose, as the [examples](#event-stores) do.

## Event stores

`--store` takes the base URL of a
[DCB HTTP API](https://github.com/dcb-events/dcb-http-api), or `memory://`:

```bash
--store http://localhost:8080      # or https://…, with a path if it has one
--store memory://                  # in the host's memory, gone when it stops – never for real data
```

A store may offer that API itself. For those that do not yet, a gateway
does: a small server of its own, between the runtime and the store. Each
example starts all three – the store, its gateway and the runtime, with
Swagger UI at http://127.0.0.1:8080/docs:

| Store | Gateway | Example |
| ----- | ------- | ------- |
| [Axon Server](https://www.axoniq.io/server) | [dcb-http-api-axonserver](https://github.com/bwaidelich/dcb-http-api-axonserver) | `docker compose -f examples/axonserver.yml up` |
| [EventSourcingDB](https://www.eventsourcingdb.io) | [dcb-http-api-eventsourcingdb](https://github.com/bwaidelich/dcb-http-api-eventsourcingdb) | `docker compose -f examples/eventsourcingdb.yml up` |
| [PostgreSQL](https://www.postgresql.org) | [dcb-http-api-postgres](https://github.com/bwaidelich/dcb-http-api-postgres) | `docker compose -f examples/postgres.yml up` |
| [Tephra](https://tephra.tqwewe.com) | [dcb-http-api-tephra](https://github.com/bwaidelich/dcb-http-api-tephra) | `docker compose -f examples/tephra.yml up` |
| [UmaDB](https://umadb.io) | [dcb-http-api-umadb](https://github.com/bwaidelich/dcb-http-api-umadb) | `docker compose -f examples/umadb.yml up` |

How to reach a store, and what is special about it, is the gateway's to
say; its README does.

- **It has to allow appends.** Gateways only read unless started with
  `--allow-append` (`DCB_HTTP_ALLOW_APPEND=true`).
- **Mind the port.** A gateway listens on 8080 by default, as the runtime
  does. On one machine, move one of them with `--listen`.
- **On start** the host asks the API what it is, and stops when it speaks
  another version (this host: 0.1), only reads, or wants another token.
- **The token never goes into the URL**, which ends up in logs:
  `DCB_STORE_TOKEN` carries it. Without TLS it can be read on the way, so
  keep the two on one machine or a private network, or use `https://`.
- **To look at the events**, ask the gateway: its `POST /read` answers
  any DCB query, a page at a time.

Up to 0.6 the host spoke to these stores itself. The gateways read and
write events the way it did, so events it stored can still be used –
with the same subject and type prefix, for EventSourcingDB.

## The HTTP API

The server answers at `http://127.0.0.1:8080`:

| Endpoint                   |                                                                                                                                                                                           |
| -------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `POST /commands/{Command}` | decide a command; the arguments as a JSON object                                                                                                                                       |
| `GET /openapi.json`        | the contract, OpenAPI 3.1, generated from the model: arguments and published events typed by the model's own types, the refusals each command can give listed. Generate a client from it |
| `GET /docs`                | Swagger UI over that contract (embedded; only with `--with-docs`)                                                                                                                         |
| `GET /projections/{Projection}` | a projection's value, read by its tags and arguments (only with `--with-projections`; [see below](#querying-projections))                                                        |
| `GET /health`              | whether the event store is serving: `{status, store: {name, head, durationMs}}` – what the store calls itself, its last position (null when empty) and how long asking it took; a 503 names the `store.name` |

Requests are validated against the contract before anything is decided.

| Status | Means                                                               |
| ------ | ------------------------------------------------------------------- |
| 200    | published: `{events, position}`                                     |
| 422    | rejected: `{rejection}`, one of the command's rejection messages    |
| 400    | the arguments do not fit the command                                |
| 404    | the model has no such command                                       |
| 409    | every attempt lost the race to a concurrent append – retry          |
| 500    | the command could not be decided (defective model, throwing script) |
| 503    | the event store failed                                              |

A `position` is a string only the store can read: hand it back as it is,
do not compare it or count with it.

Failures are RFC 9457 problem details. Every call to the store is
bounded (`--store-timeout`): a store that went away is a 503, not a
request that waits forever.

### Querying projections

`GET /projections/{Projection}` folds one of the model's projections, as
the playground does, and answers `{"value", "position"}`: its value, and
the position of the last event it folded (`null` when it folded none).
Its tags and arguments are query parameters, by name – a scalar as it
is (`c1`, `12`, `true`), a composite as JSON – each typed in the
contract, every one required.

<details>
<summary><b>Example: a course's capacity</b></summary>

```bash
curl 'http://127.0.0.1:8080/projections/CourseCapacity?courseId=c1'
```

</details>

- It is folded from the store on every request – nothing kept, nothing
  cached (`Cache-Control: no-store`), so it reflects every command
  already answered, and costs a read of every event it folds.
- A derived projection asks for the events of every projection it derives
  from in one read, so it is folded as of one position.

400 for a missing, unknown, repeated or mistyped parameter, 404 for no
such projection, 500 when it cannot be folded (a script threw, or holds
a value that is no JSON), 503 when the store failed. It
exposes what the events hold, so it is off unless asked for.

## How it works

- **The playground decides.** The component is the playground's
  `model.js` and `evaluate.js`, unchanged – the decision and the cycle
  around it (`handleCommand`, `projectFromStore`) – plus
  `src/runtime.js`, the adapter to the ports. There is no second
  implementation of the semantics.
- **Ports** (`wit/runtime.wit`):
  - exports `decider`: `init(model-json)`, `handle(command, args-json)`
    → `published | rejected | conflict | error`,
    `project(projection, params-json)` → `projected | error`, and
    `contract(with-projections)`;
  - imports `store`: `head`, `read(query)`, `append(events, condition)`,
    as the DCB specification describes them. The host implements it.
- **The decision cycle.** The evaluator asks the store once per round
  of reads, items merged by tag set:
  - one read: `read` → decide → `append(…, after: last position read)`;
  - a chained boundary: `head` → reads → decide →
    `append(…, failIfEventsMatch: every read, after: head)`.

  The component makes one attempt: a failed append condition is
  `conflict`. The host decides again, up to three attempts in all,
  waiting a random while of up to 10 ms, then 20 ms, in between
  (exponential backoff with full jitter), and only then answers 409.

- **Events in the store**: `type` is the event name, `data` the payload
  as JSON, `tags` the tags the model derives for it.

## Development

### Build and test

Needs Node 22+.

```bash
git submodule update --init
npm install
npm run build     # build/dcb-runtime.wasm and build/node/
npm test          # conformance against the playground's own evaluator
```

`npm test` runs every command scenario of the playground's shipped
models and fixtures through the component, against an in-memory store
(`hosts/node/memory-store.mjs`), and compares each outcome with the
playground's evaluator over the same events. It also pins the cycle:
how often the store is asked, conflicts, and that an event
landing between two reads of a chained boundary is not lost. And it
validates every scenario's arguments, and every response, against the
model's generated contract.

`cargo test` in `hosts/rust` holds the in-memory store and the client of
the DCB HTTP API to one suite (`src/store/conformance.rs`), through the
interface the host uses. For the client it needs a server, named by
`DCB_TEST_STORE` (and `DCB_TEST_STORE_TOKEN`); CI starts the memory server
of [dcb-http-api](https://github.com/dcb-events/dcb-http-api/tree/main/conformance#memory-server):

```bash
npm --prefix ../dcb-http-api/conformance run memory-server -- --port 8090 &
DCB_TEST_STORE=http://127.0.0.1:8090 cargo test --manifest-path hosts/rust/Cargo.toml
```

<details>
<summary><b>Smoke tests</b></summary>

Need curl and jq, the examples Docker. Each run starts the HTTP server and
checks every status, projections, and 40 requests racing for one seat –
the examples also what happens when the store or the gateway goes away:

```bash
cargo build --release --manifest-path hosts/rust/Cargo.toml
scripts/smoke.sh memory
DCB_STORE=http://127.0.0.1:8090 scripts/smoke.sh http      # an empty store
scripts/smoke.sh compose postgres                          # examples/postgres.yml
```

`compose` runs the image `DCB_IMAGE` names, the published one by default.

</details>

### Release

CI (`.github/workflows/ci.yml`) runs the conformance tests, builds the
host and runs its tests on every push to
`main` and every pull request. A tag `vX.Y.Z` –
matching `version` in `hosts/rust/Cargo.toml` – builds the hosts and
publishes them as a GitHub release (`.github/workflows/release.yml`), and
the Linux ones as the image `ghcr.io/bwaidelich/dcb-runtime` (`Dockerfile`),
after the Compose smoke test passed against it:

`make release` bumps that version, commits, tags and pushes; without
`VERSION` it asks, suggesting the next minor version:

```bash
make release              # or: make release VERSION=0.3.0
```

### Layout

- `wit/runtime.wit` – the component's world.
- `src/runtime.js` – the adapter between the WIT ports and the
  playground's store port; `src/contract.js` – the model's OpenAPI
  document.
- `scripts/build.mjs` – concatenates the sources into one module,
  `jco componentize`s it, and transpiles it for Node.
- `hosts/node/` – the Node host's in-memory store.
- `hosts/rust/` – the HTTP host (axum, wasmtime). `src/store/` is what it
  knows of an event store: the client of the DCB HTTP API (`http.rs`), the
  one in memory (`memory.rs`), and around both the timeout, the log and
  DCB's edge cases (`mod.rs`). The host embeds
  `build/dcb-runtime.wasm`, so `npm run build` comes first. Compiling the
  component to native code takes seconds, so the host keeps the result in
  the user's cache directory (`dcb-runtime/<hash>.cwasm`; beside the file,
  as `<wasm>.cwasm`, for a `--wasm` component); later starts take a
  fraction of a second.
  `assets/swagger-ui/` is swagger-ui-dist 5.32.15, unmodified.
- `Dockerfile` – the image, from the release's prebuilt Linux hosts in
  `dist/amd64/` and `dist/arm64/`; `examples/` – one Compose file per
  event store: the store, its gateway and the runtime.
- `playground/` – the playground, as a pinned submodule.

## Status

- The submodule pins a commit of the playground's `main` branch.
- The component is about 14 MB: the JavaScript engine (StarlingMonkey)
  plus all of `model.js`, including the predefined models and editing
  commands the runtime never uses.

Out of scope for now: auth, a query port for projections, idempotent
appends through the event `uuid`, metrics, reloading the model, reading
an untagged projection whose handlers never read its state as
`read(query, { backwards: true, limit: 1 })`.

## License

[MIT](LICENSE)
