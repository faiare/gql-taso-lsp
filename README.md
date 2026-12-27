# gql-taso-lsp

A language server for GraphQL, written in Rust. It speaks the
[Language Server Protocol](https://microsoft.github.io/language-server-protocol/) 3.18 over
standard input and output, and does not need Node.js.

It is developed as the GraphQL language server of Taso Code, an IDE. It contains no Taso
Code-specific extensions to the protocol, so other LSP clients can use it too.

## Features

- Diagnostics from the validation rules of the specification, with quick fixes
- Completion, signature help and hover
- Go to definition, type definition and implementation; references, highlights and rename
- Formatting that follows Prettier 3.10.3, semantic tokens, outline, workspace symbols, folding and
  selection ranges
- GraphQL embedded in JavaScript, TypeScript, Vue and Svelte: `` gql`…` ``, `` graphql`…` ``,
  `` gql(`…`) ``, `` /* GraphQL */ `…` `` and templates that start with `#graphql`

The grammar follows the latest working draft of the GraphQL specification.

## Finding the schema

Without configuration, all `.graphql`, `.graphqls` and `.gql` files of a workspace folder form one
schema, together with introspection results named `schema.json`, `introspection.json`,
`*.schema.json` or `*.introspection.json`.

The server reads `.graphqlrc`, `.graphqlrc.{json,yml,yaml}`, `graphql.config.{json,yml,yaml}`, the
`graphql` key of `package.json`, and `codegen.{yml,yaml,json}`. Configurations written in JavaScript,
TypeScript or TOML are not read. The server never uses the network: when a configuration names its
schema only by URL, nearby schema files are used instead, and unknown names are not reported.

### Schemas outside the workspace

A client can name further schema files, such as ones it has downloaded, in the `gql-taso-lsp` section
of its settings. The server asks for it with `workspace/configuration`, and asks again after
`workspace/didChangeConfiguration`.

```json
{ "gql-taso-lsp": { "schemas": ["/absolute/path/to/schema.json"] } }
```

Each entry is the absolute path of a `.graphql`, `.graphqls` or `.gql` file, or of an introspection
result (`.json`, with any name). Glob patterns are not supported. The files are added to the schema of
every workspace folder for the files that no configuration covers. They are also used, together with nearby
schema files, by projects whose configuration does not lead to any local schema file. Projects whose
configuration does are not affected. While a named file cannot be read, unknown names are not reported.

## Installation

Download an archive from the [releases](https://github.com/faiare/gql-taso-lsp/releases).

| Archive | Platform |
|---|---|
| `aarch64-apple-darwin` | macOS 11.0 or later (Apple silicon) |
| `x86_64-apple-darwin` | macOS 11.0 or later (Intel) |
| `aarch64-unknown-linux-gnu` | Linux with glibc 2.34 or later (arm64) |
| `x86_64-unknown-linux-gnu` | Linux with glibc 2.34 or later (x86_64) |

There are no Windows builds. The macOS executables are not notarized by Apple.

To check a download, put `SHA256SUMS` next to it. The second command uses the GitHub CLI to verify
that the archive was built by this repository's GitHub Actions workflow.

```sh
shasum -a 256 --ignore-missing -c SHA256SUMS
gh attestation verify gql-taso-lsp-*.tar.gz --repo faiare/gql-taso-lsp
```

Then unpack it and put `gql-taso-lsp` in a directory on your `PATH`. There are no command-line
options.

### Building from source

Rust 1.100 or later is required.

```sh
git clone https://github.com/faiare/gql-taso-lsp
cd gql-taso-lsp
cargo build --locked --profile dist
```

The executable is `target/dist/gql-taso-lsp`.

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

The server tests check every message against the official LSP 3.18 meta model. The parser
and the validation rules are compared with the reference implementation, `graphql-js`, by
`tools/oracle/syntax.mjs` and `tools/oracle/rules.mjs`, the search for embedded GraphQL with the
TypeScript parser by `embedded.mjs`, and formatting with Prettier by `format.mjs` and
`format_embedded.mjs`.

`tools/fuzz/fuzz.py` drives the server with random edits and requests, and checks that every request is
answered once, that edits keep documents valid, and that incremental answers match fresh ones.

## License

[MIT](LICENSE). The licenses of the included software are in
[`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES) and [`RUST_LICENSES`](RUST_LICENSES).
