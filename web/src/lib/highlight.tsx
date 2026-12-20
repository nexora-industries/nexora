import type { ReactNode } from "react";

type Language =
  | "rust"
  | "python"
  | "javascript"
  | "typescript"
  | "go"
  | "java"
  | "c"
  | "csharp"
  | "ruby"
  | "php"
  | "shell"
  | "json"
  | "yaml"
  | "plain";

const keywords: Record<Language, string[]> = {
  rust: ["fn", "let", "mut", "pub", "struct", "enum", "impl", "trait", "match", "if", "else", "for", "while", "loop", "return", "use", "mod", "async", "await", "const", "static", "type", "where", "self", "Self", "true", "false"],
  python: ["def", "class", "import", "from", "as", "if", "elif", "else", "for", "while", "return", "yield", "with", "try", "except", "finally", "lambda", "True", "False", "None", "and", "or", "not", "in", "is", "pass", "break", "continue", "async", "await"],
  javascript: ["function", "const", "let", "var", "class", "if", "else", "for", "while", "return", "import", "export", "from", "default", "new", "try", "catch", "finally", "throw", "async", "await", "true", "false", "null", "undefined", "typeof", "instanceof", "extends", "switch", "case", "break", "continue"],
  typescript: ["function", "const", "let", "var", "class", "interface", "type", "enum", "if", "else", "for", "while", "return", "import", "export", "from", "default", "new", "try", "catch", "finally", "throw", "async", "await", "true", "false", "null", "undefined", "typeof", "instanceof", "extends", "implements", "switch", "case", "break", "continue", "readonly", "private", "public", "protected"],
  go: ["package", "import", "func", "type", "struct", "interface", "const", "var", "if", "else", "for", "range", "return", "go", "defer", "select", "case", "switch", "break", "continue", "map", "chan", "true", "false", "nil"],
  java: ["package", "import", "class", "interface", "enum", "extends", "implements", "public", "private", "protected", "static", "final", "void", "int", "long", "boolean", "if", "else", "for", "while", "return", "new", "try", "catch", "finally", "throw", "throws", "true", "false", "null"],
  c: ["int", "long", "short", "char", "float", "double", "void", "struct", "union", "enum", "typedef", "const", "static", "if", "else", "for", "while", "return", "switch", "case", "break", "continue", "sizeof", "true", "false", "NULL"],
  csharp: ["using", "namespace", "class", "interface", "struct", "enum", "public", "private", "protected", "static", "readonly", "void", "int", "long", "bool", "string", "if", "else", "for", "foreach", "while", "return", "new", "try", "catch", "finally", "throw", "true", "false", "null", "var", "async", "await"],
  ruby: ["def", "class", "module", "end", "if", "elsif", "else", "unless", "while", "until", "for", "return", "yield", "begin", "rescue", "ensure", "true", "false", "nil", "require"],
  php: ["function", "class", "interface", "trait", "extends", "implements", "public", "private", "protected", "static", "const", "if", "else", "elseif", "foreach", "for", "while", "return", "new", "try", "catch", "finally", "throw", "true", "false", "null", "echo", "use"],
  shell: ["if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "case", "esac", "function", "export", "local", "return", "set", "echo"],
  json: ["true", "false", "null"],
  yaml: ["true", "false", "null"],
  plain: [],
};

const hashLanguages = new Set<Language>(["python", "ruby", "shell", "yaml"]);

function languageFor(path: string): Language {
  const extension = path.toLowerCase().split(".").pop() ?? "";
  return (
    {
      rs: "rust",
      py: "python",
      js: "javascript",
      jsx: "javascript",
      mjs: "javascript",
      cjs: "javascript",
      ts: "typescript",
      tsx: "typescript",
      go: "go",
      java: "java",
      kt: "java",
      kts: "java",
      c: "c",
      h: "c",
      cc: "c",
      cpp: "c",
      hpp: "c",
      cs: "csharp",
      rb: "ruby",
      php: "php",
      sh: "shell",
      bash: "shell",
      zsh: "shell",
      json: "json",
      yaml: "yaml",
      yml: "yaml",
    } as Record<string, Language>
  )[extension] ?? "plain";
}

export function highlightLine(text: string, path: string): ReactNode {
  const language = languageFor(path);
  if (language === "plain") return text || " ";
  const keywordSet = keywords[language];
  const comment = hashLanguages.has(language)
    ? "#[^\\n]*"
    : language === "json"
      ? "__never__"
      : "//[^\\n]*";
  const pattern = new RegExp(
    `(${comment}|"(?:\\\\.|[^"\\\\])*"|'(?:\\\\.|[^'\\\\])*'|\\b\\d+(?:\\.\\d+)?\\b|\\b(?:${keywordSet.join("|")})\\b)`,
    "g",
  );
  const result: ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(pattern)) {
    const index = match.index ?? 0;
    if (index > last) result.push(text.slice(last, index));
    const token = match[0];
    let className = "";
    if (token.startsWith(comment.startsWith("__") ? "\u0000" : comment.slice(0, 1)) && token !== "") {
      className = "code-com";
    } else if (token.startsWith('"') || token.startsWith("'")) {
      className = "code-str";
    } else if (/^\d/.test(token)) {
      className = "code-num";
    } else {
      className = "code-kw";
    }
    result.push(
      <span key={`${index}-${token}`} className={className}>
        {token}
      </span>,
    );
    last = index + token.length;
  }
  if (last < text.length) result.push(text.slice(last));
  return result.length > 0 ? result : text || " ";
}
