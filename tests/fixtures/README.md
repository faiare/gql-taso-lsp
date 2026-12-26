# フィクスチャ

- `syntax/kitchen_sink.graphql`: 仕様のすべての書き方。構文解析と整形に使う。
- `blog/`: 設定のないプロジェクト。スキーマは複数のファイルに分かれ、`extend` を含む。誤りは 1 つもない。
- `lighthouse/`: Laravel の Lighthouse のスキーマ。`schema-directives.graphql` は、`php artisan lighthouse:ide-helper` の書き出す形に倣って自作したもの。誤りは 1 つもない。
- `monorepo/`: 設定のある 2 つのプロジェクト。`apps/shop` は GraphQL Config、`apps/admin` は GraphQL Code Generator で、共通の `packages/shared/scalars.graphql` を使う。どちらにも、中身の違う `User` と `Query` がある。誤りは 1 つもない。
- `introspection/`: 同じスキーマの SDL と、introspection の結果。`schema.json` は、公式の実装の `introspectionFromSchema` に、すべての項目を求めて書き出したもの。
- `typescript/`: TypeScript などに埋め込んだ GraphQL。React の部品と Apollo、graphql-request、Vue、Apollo Server の書き方を 1 つずつ含む。`plain.ts` だけは GraphQL を含まない。誤りは 1 つもない。

`blog` と `lighthouse` の誤検出が 0 であることを、診断のテストで確かめる。`blog` は、公式の実装でも誤りにならない（`node tools/oracle/validate.mjs tests/fixtures/blog`）。
