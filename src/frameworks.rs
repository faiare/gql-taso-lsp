//! 仕様にはないが、広く使われる名前と書き換え。
//!
//! 宣言がなくても誤りと言えないものを、ここにまとめる。答えを足すためには使わない。

/// 結果の一部を、サーバーでなく相手の側で作るディレクティブ。付いたフィールドは、スキーマにないことがある。
const RESOLVED_BY_CLIENTS: [&str; 3] = ["client", "rest", "type"];

/// クエリの側で、送る前に取り除かれるか、道具だけが読むディレクティブ。スキーマには書かれない。
const CLIENT_DIRECTIVES: [&str; 44] = [
    // Apollo Client。
    "client",
    "connection",
    "export",
    "live",
    "nonreactive",
    "rest",
    "type",
    "unmask",
    // 仕様の提案の途中のもの。
    "defer",
    "stream",
    // Relay。
    "alias",
    "appendEdge",
    "appendNode",
    "argumentDefinitions",
    "arguments",
    "assignable",
    "catch",
    "dangerously_unaliased_fixme",
    "deleteEdge",
    "deleteRecord",
    "exec_time_resolvers",
    "inline",
    "live_query",
    "match",
    "module",
    "no_inline",
    "preloadable",
    "prependEdge",
    "prependNode",
    "raw_response_type",
    "refetchable",
    "relay",
    "relay_test_operation",
    "required",
    "stream_connection",
    "throwOnFieldError",
    "updatable",
    "waterfall",
    // urql と gql.tada。
    "_optional",
    "_relayPagination",
    "_required",
    "_simplePagination",
    "_unmask",
    "populate",
];

/// スキーマになくても、クエリに書けるディレクティブか。
#[must_use]
pub fn is_client_directive(name: &str) -> bool {
    CLIENT_DIRECTIVES.contains(&name)
}

/// 付いたフィールドを、スキーマと照合できなくするディレクティブか。宣言のないものについて尋ねる。
#[must_use]
pub fn hides_field(name: &str) -> bool {
    !is_client_directive(name) || RESOLVED_BY_CLIENTS.contains(&name)
}

/// 宣言がなくても使える型の名前か。
#[must_use]
pub fn is_implicit_type(name: &str) -> bool {
    // Lighthouse は、`_` をディレクティブの作る型に置き換える。
    name == "_"
        // AppSync の `AWSDateTime` など。
        || name.starts_with("AWS")
        // Apollo Federation。取り込んだものは `federation__FieldSet` のように書く。
        || matches!(name, "_Any" | "_Entity" | "_Service" | "FieldSet" | "_FieldSet")
        || name.find("__").is_some_and(|at| at > 0)
}

/// 宣言がなくても、クエリの型で選べるフィールドの名前か。Apollo Federation が足す。
#[must_use]
pub fn is_implicit_field(name: &str) -> bool {
    matches!(name, "_entities" | "_service")
}

/// スキーマの側のディレクティブが、付いたフィールドの結果の型と引数を書き換えるか。
///
/// Lighthouse は、`@paginate` と、`type:` を書いた `@hasMany` などの付いたフィールドを、ページに分けた型にする。
#[must_use]
pub fn rewrites_field(directive: &str, has_type: bool) -> bool {
    directive == "paginate" || (has_type && directive.to_ascii_lowercase().contains("many"))
}

/// 付いたフィールドに、書かれていない引数を足すディレクティブか。
#[must_use]
pub fn adds_arguments(directive: &str) -> bool {
    directive == "softDeletes"
}
