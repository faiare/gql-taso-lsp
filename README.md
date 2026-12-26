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

## Building

Rust 1.100 or later is required.

```sh
cargo build --locked --profile dist
```

The executable is `target/dist/gql-taso-lsp`. There are no command-line options.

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
