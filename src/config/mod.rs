//! プロジェクトの設定。GraphQL Config と GraphQL Code Generator のファイルを読む。
//!
//! - GraphQL Config: <https://the-guild.dev/graphql/config/docs>
//! - GraphQL Code Generator: <https://the-guild.dev/graphql/codegen/docs/config-reference/codegen-config>
//!
//! スキーマの在りかが分からなければ、推測せず、揃っていないものとする（[`Patterns::is_certain`]）。

pub mod glob;
mod value;
mod yaml;

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glob::Pattern;
use value::Node;

/// 読む設定の大きさの上限（バイト）。
pub const MAX_SIZE: usize = 1024 * 1024;

/// 1 つの設定の、`*` などを含むパターンの数の上限。ファイルごとに、すべてと照合する。
const MAX_GLOBS: usize = 1000;

const MAX_PROJECTS: usize = 1000;

/// 1 つの設定の、すべてのプロジェクトを合わせたパターンの数の上限。出力ごとに同じスキーマを持つので、掛け合わさる。
const MAX_PATTERNS: usize = 100_000;

/// 1 つの設定の、すべてのプロジェクトを合わせた [`Patterns::weight`] の上限。約 100 MB。`{a,b}` を開くと、
/// 短い設定から、長いパターンがいくつもできる。
const MAX_WEIGHT: usize = 4_000_000;

/// 作業フォルダーのすべての設定を合わせた、プロジェクトの数の上限。
///
/// 数百のアプリのあるモノレポで、どのアプリにも設定がいくつかあっても、当たらない。
const MAX_ALL_PROJECTS: usize = 5000;

/// 読む設定の名前。同じディレクトリでは、前にあるものを使う。GraphQL Config の中の順は、公式の実装と同じ。
const NAMES: [&str; 11] = [
    "graphql.config.json",
    "graphql.config.yaml",
    "graphql.config.yml",
    ".graphqlrc",
    ".graphqlrc.json",
    ".graphqlrc.yml",
    ".graphqlrc.yaml",
    PACKAGE,
    "codegen.yml",
    "codegen.yaml",
    "codegen.json",
];

const PACKAGE: &str = "package.json";

/// 設定のありうる名前の、LSP の glob。
pub const GLOB: &str = "**/{.graphqlrc,.graphqlrc.*,graphql.config.*,package.json,codegen.*}";

/// 設定のありうるファイルか。中を見るまで、本当に設定かは分からない。
#[must_use]
pub fn is_config(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| NAMES.contains(&name) || is_code(name))
}

/// 実行しないと分からない設定。TOML も、読む仕組みを持たない。
fn is_code(name: &str) -> bool {
    let known = ["graphql.config.", ".graphqlrc.", "codegen."];
    let extension = known.iter().find_map(|start| name.strip_prefix(start));
    extension.is_some_and(|extension| {
        ["ts", "cts", "mts", "js", "cjs", "mjs", "toml"].contains(&extension)
    })
}

/// 1 つの設定ファイル。
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub path: PathBuf,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// 書かれた順の、1 つ以上のプロジェクト。
    Projects(Vec<Arc<Project>>),
    /// 実行しないと分からない。
    Code,
    Unreadable,
    /// ほかの設定と合わせると多すぎるので、使わない。
    Excess,
}

/// 作業フォルダーのすべての設定を合わせた量。
#[derive(Default)]
pub struct Total {
    projects: usize,
    weight: usize,
}

impl Total {
    /// `config` を加える。加えると多すぎるなら、中身を [`Content::Excess`] にする。
    pub fn add(&mut self, config: &mut Config) {
        let projects = self.projects + config.projects().len();
        let weights = config.projects().iter().map(|project| project.weight());
        let weight = self.weight + weights.sum::<usize>();
        if projects > MAX_ALL_PROJECTS || weight > MAX_WEIGHT {
            config.content = Content::Excess;
        } else {
            (self.projects, self.weight) = (projects, weight);
        }
    }
}

/// 同じスキーマを使うファイルの範囲。
#[derive(Debug, Default, PartialEq)]
pub struct Project {
    /// 設定のあるディレクトリ。
    pub directory: PathBuf,
    pub schema: Patterns,
    pub documents: Patterns,
    pub include: Patterns,
    pub exclude: Patterns,
}

impl Project {
    fn parts(&self) -> [&Patterns; 4] {
        [&self.schema, &self.documents, &self.include, &self.exclude]
    }

    fn weight(&self) -> usize {
        self.parts().iter().map(|part| part.weight).sum()
    }
}

impl Config {
    /// 設定 `path` の中身 `source` を読む。GraphQL の設定でなければ `None`。
    #[must_use]
    pub fn read(path: &Path, source: &str) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let directory = path.parent()?;
        let is_codegen = name.starts_with("codegen.");
        let config = |content| {
            Some(Self {
                path: path.to_owned(),
                content,
            })
        };
        if is_code(name) {
            // `codegen.ts` は、ほかの用途のファイルにもある名前。
            let is_other = is_codegen && !source.contains("generates");
            return if is_other {
                None
            } else {
                config(Content::Code)
            };
        }
        if source.len() > MAX_SIZE {
            // 大きな `package.json` に、設定のあることはまずない。
            return if name == PACKAGE {
                None
            } else {
                config(Content::Unreadable)
            };
        }
        let node = if name == PACKAGE {
            // ほかの道具の誤りと区別できないので、壊れた `package.json` は設定とみなさない。
            value::json_property(source, "graphql").ok()?
        } else if name.ends_with(".json") {
            serde_json::from_str(source).ok()
        } else {
            // `.graphqlrc` には、JSON も書ける。
            serde_json::from_str(source)
                .ok()
                .or_else(|| yaml::parse(source))
        };
        let projects = match &node {
            // 同じスキーマから、いくつも書き出すことが多い。
            Some(node) if is_codegen => collect(codegen(directory, node), true),
            Some(node) => collect(graphql_config(directory, node), false),
            None if name == PACKAGE => return None,
            None => None,
        };
        match projects {
            Some(projects) if !projects.is_empty() => config(Content::Projects(projects)),
            Some(_) if is_codegen || name == PACKAGE => None,
            _ => config(Content::Unreadable),
        }
    }

    /// 同じディレクトリに 2 つ以上あるときの順。小さい方を使う。
    #[must_use]
    pub fn rank(&self) -> usize {
        let name = self.path.file_name().and_then(|name| name.to_str());
        let known = NAMES.iter().position(|known| Some(*known) == name);
        known.unwrap_or(NAMES.len())
    }

    /// 読めたプロジェクト。
    #[must_use]
    pub fn projects(&self) -> &[Arc<Project>] {
        match &self.content {
            Content::Projects(projects) => projects,
            Content::Code | Content::Unreadable | Content::Excess => &[],
        }
    }
}

/// 書かれた順に集める。`is_unique` なら、同じものは 1 つにする。多すぎれば `None`。
fn collect(projects: impl Iterator<Item = Project>, is_unique: bool) -> Option<Vec<Arc<Project>>> {
    let mut found: Vec<Arc<Project>> = Vec::new();
    let (mut count, mut weight) = (0, 0);
    for (read, project) in projects.enumerate() {
        // 同じものも数える。読む手間は変わらない。
        count += project.parts().map(Patterns::len).iter().sum::<usize>();
        weight += project.weight();
        if read >= MAX_PROJECTS || count > MAX_PATTERNS || weight > MAX_WEIGHT {
            return None;
        }
        if !is_unique || found.iter().all(|known| **known != project) {
            found.push(Arc::new(project));
        }
    }
    Some(found)
}

/// `projects` か、名前のない 1 つ。スキーマの書かれていないものは、設定とみなさない。
fn graphql_config(directory: &Path, node: &Node) -> impl Iterator<Item = Project> {
    let read = |node: &Node| Project {
        directory: directory.to_owned(),
        schema: Patterns::files(directory, &[node.get("schema")]).into_schema(),
        documents: Patterns::files(directory, &[node.get("documents")]),
        include: Patterns::files(directory, &[node.get("include")]),
        exclude: Patterns::files(directory, &[node.get("exclude")]),
    };
    let projects = node.get("projects");
    let single = projects.is_none() && node.get("schema").is_some();
    let projects = projects.map_or(&[][..], Node::entries).iter();
    let projects = projects.map(|(_, node)| node);
    projects.chain(single.then_some(node)).map(read)
}

/// 出力ごとに足した `schema` があれば、別のプロジェクトにする。
fn codegen(directory: &Path, node: &Node) -> impl Iterator<Item = Project> {
    let (schema, documents) = (node.get("schema"), node.get("documents"));
    let outputs = node.get("generates").map_or(&[][..], Node::entries);
    let (own, shared): (Vec<_>, Vec<_>) = outputs
        .iter()
        .map(|(_, output)| output)
        .partition(|output| output.get("schema").is_some());
    let has_shared = schema.is_some() && (own.is_empty() || !shared.is_empty());
    let shared = has_shared.then(|| {
        let mut all = vec![documents];
        all.extend(shared.iter().map(|output| output.get("documents")));
        Project {
            schema: Patterns::files(directory, &[schema]).into_schema(),
            documents: Patterns::files(directory, &all),
            directory: directory.to_owned(),
            ..Project::default()
        }
    });
    // 同じ書き方の出力も、共通のものも、1 度だけ読む。
    let own = own.into_iter();
    let own = own.map(|output| (output.get("schema"), output.get("documents")));
    let mut known = HashSet::new();
    let own: Vec<_> = own.filter(|written| known.insert(*written)).collect();
    let read = |node| Patterns::files(directory, &[node]);
    let common = (!own.is_empty()).then(|| (read(schema), read(documents)));
    let (schema, documents) = common.unwrap_or_default();
    let own = own.into_iter().map(move |written| Project {
        schema: schema.with(directory, written.0).into_schema(),
        documents: documents.with(directory, written.1),
        directory: directory.to_owned(),
        ..Project::default()
    });
    shared.into_iter().chain(own)
}

/// 設定の 1 つの項目に書かれた、ファイルの範囲。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patterns {
    /// 1 つのファイルを指すもの。いくつあっても、すぐに引ける。
    files: HashSet<PathBuf>,
    globs: Vec<Pattern>,
    /// `!` で除くもの。
    excluded: Vec<Pattern>,
    /// ファイルでないもの（URL など）や、読めない書き方がある。
    has_unknown: bool,
    /// 読んだものの [`Pattern::weight`] の合計。
    weight: usize,
}

impl Patterns {
    /// `documents` など。読めない書き方は、ないものとする。
    fn files(directory: &Path, nodes: &[Option<&Node>]) -> Self {
        let mut patterns = Self::default();
        for node in nodes.iter().flatten() {
            patterns.add(directory, node);
        }
        patterns
    }

    /// `node` を加えたもの。
    fn with(&self, directory: &Path, node: Option<&Node>) -> Self {
        let mut patterns = self.clone();
        if let Some(node) = node {
            patterns.add(directory, node);
        }
        patterns
    }

    /// `schema` として読んだもの。
    fn into_schema(mut self) -> Self {
        // TypeScript などでは、埋め込んだものは読めるが、プログラムで組み立てたものは分からない。
        let is_known = |name: &str| ["graphql", "graphqls", "gql", "json"].contains(&name);
        let files = self.files.iter().map(|path| path.extension());
        let files = files.map(|name| name.map(|name| name.to_string_lossy()));
        let globs = self.globs.iter().map(Pattern::extension);
        let mut extensions = files.chain(globs);
        let is_known = |name: Option<Cow<str>>| name.is_some_and(|name| is_known(&name));
        self.has_unknown |= !extensions.all(is_known);
        self.has_unknown |= self.files.is_empty() && self.globs.is_empty();
        self
    }

    /// 文字列か、その並びか、codegen の `{パス: {…}}`。
    fn add(&mut self, directory: &Path, node: &Node) {
        match node {
            Node::Text(text) => self.add_text(directory, text),
            Node::List(items) => {
                for item in items {
                    match item {
                        // 並びの中に、並びは書けない。
                        Node::List(_) => self.has_unknown = true,
                        item => self.add(directory, item),
                    }
                }
            }
            Node::Map(entries) => {
                for (text, options) in entries {
                    // 自作の読み取りは、ファイルに書かれていない宣言を足せる。
                    self.has_unknown |= options.get("loader").is_some();
                    self.add_text(directory, text);
                }
            }
            Node::Null | Node::Other => self.has_unknown = true,
        }
    }

    fn add_text(&mut self, directory: &Path, text: &str) {
        if self.len() >= MAX_PATTERNS || self.weight >= MAX_WEIGHT {
            self.has_unknown = true;
            return;
        }
        let text = self.expand(text.trim());
        // `git:` と `github:` は、codegen がほかの所から読む。改行があれば、スキーマがじかに書かれている。
        let is_elsewhere = text.contains("://") || text.contains('\n');
        let is_remote = text.starts_with("git:") || text.starts_with("github:");
        if text.is_empty() || is_elsewhere || is_remote {
            self.has_unknown = true;
            return;
        }
        let excluded = text.strip_prefix('!').filter(|rest| !rest.starts_with('('));
        let Some(patterns) = glob::parse(directory, excluded.unwrap_or(&text)) else {
            self.has_unknown = true;
            return;
        };
        for pattern in patterns {
            self.weight += pattern.weight();
            if excluded.is_none() && pattern.is_literal() {
                self.files.insert(pattern.base().to_owned());
            } else if self.globs.len() + self.excluded.len() >= MAX_GLOBS {
                self.has_unknown = true;
            } else if excluded.is_some() {
                self.excluded.push(pattern);
            } else {
                self.globs.push(pattern);
            }
        }
    }

    /// `${名前:既定の値}` を、既定の値にしたもの。既定の値もなければ空。
    ///
    /// 環境変数は、道具を動かす所のもので、ここからは分からない。
    fn expand(&mut self, text: &str) -> String {
        let mut expanded = String::new();
        let mut rest = text;
        while let Some(start) = rest.find("${") {
            self.has_unknown = true;
            expanded.push_str(&rest[..start]);
            let Some(end) = rest[start..].find('}') else {
                return String::new();
            };
            let Some((_, default)) = rest[start + 2..start + end].split_once(':') else {
                return String::new();
            };
            expanded.push_str(default.trim_matches(['"', '\'']));
            rest = &rest[start + end + 1..];
        }
        expanded + rest
    }

    fn len(&self) -> usize {
        self.files.len() + self.globs.len() + self.excluded.len()
    }

    /// 書かれたものがすべて、ファイルとして読めたか。
    #[must_use]
    pub fn is_certain(&self) -> bool {
        !self.has_unknown
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.globs.is_empty()
    }

    /// `path` を指しているか。`node_modules` などの中のものは、そこまでを決まった名前で書いたときだけ。
    #[must_use]
    pub fn names(&self, path: &Path) -> bool {
        self.finds(path, Pattern::names)
    }

    /// `path` に当たるか。どこにあってもよい。
    #[must_use]
    pub fn matches(&self, path: &Path) -> bool {
        self.finds(path, Pattern::matches)
    }

    fn finds(&self, path: &Path, is_hit: fn(&Pattern, &Path) -> bool) -> bool {
        (self.files.contains(path) || self.globs.iter().any(|glob| is_hit(glob, path)))
            && !self.excluded.iter().any(|glob| glob.matches(path))
    }

    /// 決まった名前で書かれたファイル。
    pub fn literals(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(PathBuf::as_path)
    }

    /// どのパターンの始まりも含む、いちばん深いディレクトリ。何も書かれていなければ `None`。
    #[must_use]
    pub fn directory(&self) -> Option<PathBuf> {
        let files = self.literals().filter_map(Path::parent);
        let mut all = files.chain(self.globs.iter().map(Pattern::base));
        let first = all.next()?;
        let common = all.fold(first, |common, next| {
            let mut above = common.ancestors();
            above
                .find(|above| next.starts_with(above))
                .unwrap_or(common)
        });
        Some(common.to_owned())
    }

    pub fn globs(&self) -> &[Pattern] {
        &self.globs
    }

    /// `!` で除くもの。
    pub fn excluded(&self) -> &[Pattern] {
        &self.excluded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(name: &str, source: &str) -> Option<Content> {
        Config::read(&Path::new("/p").join(name), source).map(|config| config.content)
    }

    fn projects(name: &str, source: &str) -> Vec<Arc<Project>> {
        match read(name, source) {
            Some(Content::Projects(projects)) => projects,
            other => panic!("{name}: {other:?}"),
        }
    }

    #[test]
    fn every_form_of_graphql_config_is_read() {
        let yaml = "schema: s.graphql\ndocuments: [src/**/*.gql, '!src/x/**']\nexclude: src/y/*\n";
        let json = r#"{"schema": "s.graphql", "documents": ["src/**/*.gql", "!src/x/**"],
            "exclude": "src/y/*"}"#;
        let package = format!(r#"{{"name": "a", "version": 1, "graphql": {json}}}"#);
        for (name, source) in [
            (".graphqlrc", yaml),
            (".graphqlrc", json),
            (".graphqlrc.yml", yaml),
            (".graphqlrc.yaml", yaml),
            (".graphqlrc.json", json),
            ("graphql.config.json", json),
            ("graphql.config.yml", yaml),
            ("package.json", &package),
        ] {
            assert!(is_config(Path::new(name)), "{name}");
            let projects = projects(name, source);
            let [project] = &projects[..] else {
                panic!("{name}");
            };
            assert!(project.schema.is_certain(), "{name}");
            assert!(project.schema.names(Path::new("/p/s.graphql")));
            assert!(project.documents.names(Path::new("/p/src/a/b.gql")));
            assert!(!project.documents.names(Path::new("/p/src/x/b.gql")));
            assert!(project.exclude.matches(Path::new("/p/src/y/b.gql")));
        }
    }

    #[test]
    fn projects_keep_their_order() {
        let source = "projects:\n  z:\n    schema: z.graphql\n  a:\n    schema: a.graphql\n";
        for source in [
            source,
            r#"{"projects": {"z": {"schema": "z.graphql"}, "a": {"schema": "a.graphql"}}}"#,
        ] {
            let projects = projects(".graphqlrc", source);
            assert_eq!(projects.len(), 2);
            assert!(projects[0].schema.names(Path::new("/p/z.graphql")));
        }
    }

    #[test]
    fn outputs_of_codegen_can_have_their_own_schema() {
        let plain = "schema: s.graphql\ngenerates:\n  a.ts:\n    documents: a/*.graphql\n  b.ts:\n    plugins: []\n";
        let found = projects("codegen.yml", plain);
        assert_eq!(found.len(), 1);
        assert!(found[0].documents.names(Path::new("/p/a/x.graphql")));
        let split = "schema:\n  - s.graphql:\n      noRequire: true\ngenerates:\n  a.ts:\n    schema: a.graphql\n  b.ts:\n    schema: b.graphql\n  c.ts:\n    schema: a.graphql\n";
        let found = projects("codegen.yaml", split);
        assert_eq!(found.len(), 2);
        for project in &found {
            assert!(project.schema.names(Path::new("/p/s.graphql")));
        }
        assert!(found[1].schema.names(Path::new("/p/b.graphql")));
    }

    #[test]
    fn schemas_that_are_not_files_are_uncertain() {
        let schema = |value: &str| {
            let source = format!("schema: {value}\n");
            projects(".graphqlrc", &source).remove(0)
        };
        for value in [
            "http://localhost:4000/graphql",
            "[s.graphql, 'https://x/graphql']",
            "${SCHEMA}",
            "${SCHEMA:./s.graphql}",
            "github:owner/repo#main:s.graphql",
            "s.{graphql,ts}",
            "s/**/*",
            "'!(s).graphql'",
            "[]",
            "\"type Query {\\n a: Int }\"",
            "{s.graphql: {loader: ./x.js}}",
        ] {
            assert!(!schema(value).schema.is_certain(), "{value}");
        }
        let path = Path::new("/p/s.graphql");
        assert!(schema("${SCHEMA:./s.graphql}").schema.names(path));
        assert!(schema("${A:\"s\"}.${B:graphql}").schema.names(path));
        assert!(
            schema("[s.graphql, 'https://x/graphql']")
                .schema
                .names(path)
        );
        assert!(schema("['*.graphql', 'a/b.json']").schema.is_certain());
    }

    #[test]
    fn what_cannot_be_read_is_told_apart() {
        for (name, source, expected) in [
            (
                "graphql.config.ts",
                "export default {}",
                Some(Content::Code),
            ),
            (".graphqlrc.toml", "schema = 'a'", Some(Content::Code)),
            (
                "codegen.ts",
                "export default { generates: {} }",
                Some(Content::Code),
            ),
            ("codegen.ts", "export function emit() {}", None),
            ("codegen.yml", "openapi: 3", None),
            (
                "package.json",
                r#"{"dependencies": {"graphql": "16"}}"#,
                None,
            ),
            ("package.json", r#"{"graphql": "16"}"#, None),
            ("package.json", "{", None),
            (".graphqlrc", "schema: &a b", Some(Content::Unreadable)),
            (".graphqlrc.json", "{", Some(Content::Unreadable)),
            (".graphqlrc", "", Some(Content::Unreadable)),
        ] {
            assert_eq!(read(name, source), expected, "{name}: {source}");
        }
        for name in [
            "codegen.md",
            "graphql.config.jsonc",
            "x.graphqlrc",
            "tsconfig.json",
        ] {
            assert!(!is_config(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn huge_configs_are_harmless() {
        let many = |line: &str, count| -> String {
            (0..count)
                .map(|at| line.replace('#', &format!("{at}")))
                .collect()
        };
        let files = projects(
            ".graphqlrc",
            &format!("schema:\n{}", many("- a#.graphql\n", 50_000)),
        );
        assert!(files[0].schema.is_certain());
        assert!(files[0].schema.names(Path::new("/p/a49999.graphql")));
        let globs = projects(
            ".graphqlrc",
            &format!("schema:\n{}", many("- a#/*.graphql\n", 50_000)),
        );
        assert!(!globs[0].schema.is_certain());
        assert_eq!(globs[0].schema.globs().len(), MAX_GLOBS);
        let source = format!("projects:\n{}", many("  p#:\n    schema: a\n", 5000));
        assert_eq!(read(".graphqlrc", &source), Some(Content::Unreadable));
        let long = " ".repeat(MAX_SIZE + 1);
        assert_eq!(read(".graphqlrc", &long), Some(Content::Unreadable));
        let deep = "[".repeat(100_000);
        assert_eq!(read(".graphqlrc.json", &deep), Some(Content::Unreadable));
    }
}
