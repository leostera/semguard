// Stamps the universal rules into each language's pack (RFD0025): the bugs every language
// can write the same way, read from the fields its grammar names (`left`, `right`,
// `operator`, `condition`, `alternative`), so one rule serves every grammar that has
// them. A pack gets the rules its grammar can show; its fixture breaks each one.
//
//   node scripts/universal-rules.ts          every pack below
//   node scripts/universal-rules.ts go c     the packs named
import { mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

type Rule =
  | "identical-operands"
  | "self-assignment"
  | "duplicate-condition"
  | "assignment-in-condition"
  | "invisible-unicode"
  | "hardcoded-secret"
  | "identical-branches"
  | "stray-semicolon"
  | "constant-condition"
  | "unreachable-code"
  | "duplicate-map-key";

// What every pack whose syntax has text and comments gets.
const text: Rule[] = ["invisible-unicode", "hardcoded-secret"];
// The scripts that write no space between words, and mark where a line may break with a
// zero-width space: Thai, Lao and Tibetan; Myanmar; Khmer; New Tai Lue, Khmer's symbols,
// Buginese and Tai Tham; Balinese; Javanese and Myanmar's extensions.
const unspaced = [
  "\\x{0E00}-\\x{0FFF}",
  "\\x{1000}-\\x{109F}",
  "\\x{1780}-\\x{17FF}",
  "\\x{1980}-\\x{1AAF}",
  "\\x{1B00}-\\x{1B7F}",
  "\\x{A980}-\\x{A9FF}",
  "\\x{AA60}-\\x{AA7F}",
].join("");
// Every character the invisible-unicode rule looks for, and every prefix of a key the
// hardcoded-secret rule does: a text without one is none of their findings.
const invisible = "[\\x{202A}-\\x{202E}\\x{2066}-\\x{2069}\\x{200B}\\x{2060}\\x{FEFF}]";
const prefixes = "PRIVATE KEY-----|AKIA|ASIA|gh[pousr]_|github_pat_|sk-(proj|ant)-|xox[abprs]-|[sr]k_live_|AIza";
// What a pack whose grammar names an operator's sides and an `if`'s parts gets.
const code: Rule[] = [...text, "identical-operands", "self-assignment", "duplicate-condition"];

// What a pack whose grammar names an `if`'s branches (`consequence`, `alternative`) or
// writes them as two blocks either side of its `else` gets.
const branches: Rule[] = ["identical-branches", "constant-condition"];
// What a C-like grammar, where `;` is a statement, gets.
const semicolons: Rule[] = ["stray-semicolon"];

// Each pack: its relations' prefix, and its rules.
const packs: Record<string, { prefix: string; rules: Rule[] }> = {
  asm: { prefix: "asm", rules: text },
  bash: { prefix: "bash", rules: [...text, "identical-operands", "duplicate-condition"] },
  c: { prefix: "c", rules: [...code, "assignment-in-condition", ...branches, ...semicolons, "unreachable-code"] },
  carbon: { prefix: "carbon", rules: text },
  clojure: { prefix: "clojure", rules: text },
  cpp: { prefix: "cpp", rules: [...code, "assignment-in-condition", ...branches, ...semicolons, "unreachable-code"] },
  crystal: { prefix: "crystal", rules: text },
  csharp: { prefix: "cs", rules: [...code, "assignment-in-condition", ...branches, ...semicolons, "unreachable-code"] },
  d: { prefix: "d", rules: [...text, ...branches, ...semicolons, "unreachable-code"] },
  dart: { prefix: "dart", rules: [...text, "identical-branches", "unreachable-code", "duplicate-map-key"] },
  datalog: { prefix: "datalog", rules: text },
  elixir: { prefix: "elixir", rules: [...text, "duplicate-map-key"] },
  erlang: { prefix: "erlang", rules: [...text, "identical-operands", "duplicate-map-key"] },
  fortran: { prefix: "fortran", rules: [...text, "identical-operands", "self-assignment"] },
  fsharp: { prefix: "fsharp", rules: text },
  gdscript: { prefix: "gdscript", rules: [...code, ...branches] },
  gleam: { prefix: "gleam", rules: [...text, "identical-operands"] },
  go: { prefix: "go", rules: [...code, ...branches, "unreachable-code", "duplicate-map-key"] },
  haskell: { prefix: "haskell", rules: text },
  java: { prefix: "java", rules: [...code, "assignment-in-condition", ...branches, ...semicolons] },
  json: { prefix: "json", rules: text },
  julia: { prefix: "julia", rules: [...text, "constant-condition"] },
  kotlin: { prefix: "kotlin", rules: [...text, "identical-operands", "self-assignment", ...branches, "unreachable-code"] },
  lean: { prefix: "lean", rules: text },
  lua: { prefix: "lua", rules: [...text, "identical-operands", ...branches] },
  make: { prefix: "make", rules: text },
  mojo: { prefix: "mojo", rules: [...text, "duplicate-condition", "constant-condition", "duplicate-map-key"] },
  nix: { prefix: "nix", rules: [...text, "identical-operands", "duplicate-condition", "identical-branches"] },
  objc: { prefix: "objc", rules: [...text, "self-assignment", "assignment-in-condition", ...branches, ...semicolons, "unreachable-code"] },
  ocaml: { prefix: "ocaml", rules: [...text, "identical-operands"] },
  odin: { prefix: "odin", rules: [...text, "identical-operands"] },
  perl: { prefix: "perl", rules: [...text, "identical-operands", "self-assignment", "duplicate-condition"] },
  php: { prefix: "php", rules: [...code, "assignment-in-condition", ...branches, ...semicolons, "unreachable-code"] },
  prolog: { prefix: "prolog", rules: text },
  proto: { prefix: "proto", rules: text },
  python: { prefix: "py", rules: text },
  rescript: { prefix: "rescript", rules: [...text, "identical-operands"] },
  ruby: { prefix: "ruby", rules: [...code, ...branches, "unreachable-code", "duplicate-map-key"] },
  rust: { prefix: "rust", rules: ["invisible-unicode"] },
  spock: { prefix: "spock", rules: ["invisible-unicode"] },
  sql: { prefix: "sql", rules: [...text, "identical-operands"] },
  swift: { prefix: "swift", rules: [...text, ...branches, "unreachable-code", "duplicate-map-key"] },
  toml: { prefix: "toml", rules: text },
  verse: { prefix: "verse", rules: text },
  wasm: { prefix: "wasm", rules: ["invisible-unicode"] },
  yaml: { prefix: "yaml", rules: [...text, "duplicate-map-key"] },
  zig: { prefix: "zig", rules: [...text, "identical-operands", "constant-condition", "unreachable-code"] },
  zsh: { prefix: "zsh", rules: [...text, "identical-operands", "duplicate-condition"] },
};

// A file of tests, or of their data: a rule about what ships leaves it alone.
const tests = `(^|/)(tests?|spec|specs|__tests__|test[-_]?data|fixtures?)/|[_.-]test[.]|[_.-]spec[.]|Tests?[.][a-z]+$`;

const generated = `% A file a tool wrote, as its header says (\`Code generated ... DO NOT EDIT\`, JavaCC's
% \`Generated By\`, \`<auto-generated>\`): how it's written is the tool's, not a slip.
generated(File) :-
  L:comment(_, _, T, File, Line),
  Line <= 10,
  matchesRegex(T, "(?i)do not edit|@generated|auto-generated|generated (by|from|with|using)|code generated").`;

const broken = `% Code the parser couldn't read all of: an \`ERROR\`, and every node it's written in. Its
% statements may be in the wrong place (a C macro it didn't expand), so they aren't read.
broken(E) :- L:node(E, "ERROR", _, _, _).
broken(A) :- broken(X), L:parent(X, A, _, _).`;

const sides = `% The two sides of a binary node with identical shapes, as its grammar names them:
% checking shapes first filters >99% of binary nodes before running any regexes.
pair_same(B, X, Y) :- L:parent(X, B, "left", _), L:parent(Y, B, "right", _), L:shape(X, Shape), L:shape(Y, Shape).
pair_same(B, X, Y) :- L:parent(X, B, "lhs", _), L:parent(Y, B, "rhs", _), L:shape(X, Shape), L:shape(Y, Shape).
written(X) :- pair_same(_, X, _), L:node(X, K, _, _, _), matchesRegex(K, "[a-zA-Z]").
written(Y) :- pair_same(_, _, Y), L:node(Y, K, _, _, _), matchesRegex(K, "[a-zA-Z]").
sides(B, X, Y) :- pair_same(B, X, Y), written(X), written(Y).`;

const inMacro = (seed: string) => `% Code in a macro's arguments (\`JSG_TS_OVERRIDE(type T = T)\`), which needn't be read as written,
% and in a template's arguments, where an assignment isn't C++ (TypeScript's \`<T = T>\`, in
% such a macro, reads so).
up(N, N) :- ${seed}.
up(N, P) :- up(N, C), L:parent(C, P, _, _).
in_macro(N) :- up(N, C), L:node(C, "template_argument_list", _, _, _).
in_macro(N) :-
  up(N, C),
  L:node(C, "call_expression", _, _, _),
  L:parent(F, C, "function", _),
  L:text(F, Name),
  matchesRegex(Name, "^[A-Z][A-Z0-9_]+$").
% At a class's or file's top, a macro's call reads as a function's declaration.
in_macro(N) :-
  up(N, C),
  L:node(C, "function_declarator", _, _, _),
  L:parent(F, C, "declarator", _),
  L:text(F, Name),
  matchesRegex(Name, "^[A-Z][A-Z0-9_]+$").`;

const rules: Record<Rule, string> = {
  "identical-operands": `% The same code on both sides of a comparison, or of a logical or arithmetic operator.
%
% \`a.x == a.x\`, \`n - n\`, \`ok && ok\`: the result is fixed, so one side is a slip for what
% was meant. lintbook's eq-op; staticcheck SA4000, Clippy eq_op, Error Prone SelfEquals
% (RFD0025). A bare name compared with itself (\`x != x\`) is left alone, as it's how a NaN
% is told apart, and so is a side that calls something, which may answer differently each
% time (\`rand() - rand()\`). An assignment or binding isn't an operator here, though it
% may be written \`=\` (SQL's and OCaml's \`=\` compares). Tests are left alone: they compare a value with itself on
% purpose.
fixed("=="). fixed("!="). fixed("==="). fixed("!=="). fixed("<"). fixed(">"). fixed("<=").
fixed(">="). fixed("&&"). fixed("||"). fixed("and"). fixed("or"). fixed("-"). fixed("/").
fixed("%"). fixed("~="). fixed("/="). fixed("=:="). fixed("=/="). fixed("<>"). fixed("xor").
fixed("andalso"). fixed("orelse"). fixed(".eq."). fixed(".ne."). fixed(".and."). fixed(".or.").
fixed("-lt"). fixed("-gt"). fixed("=").
% A shell's \`-eq\` and \`-ne\` aren't: \`[ "$n" -eq "$n" ]\` asks whether \`n\` is a number, as
% \`x != x\` asks for a NaN (bash-it's \`[ "$1" -eq "$1" ] > /dev/null 2>&1\`).
% Comparisons a NaN answers differently, of a value with itself.
nan_check("=="). nan_check("!="). nan_check("==="). nan_check("!=="). nan_check("~=").
nan_check("/="). nan_check("<>"). nan_check(".eq."). nan_check(".ne.").
${sides}
operator(B, Op) :- sides(B, _, _), L:parent(O, B, "operator", _), L:text(O, Op).
operator(B, Op) :- sides(B, _, _), L:parent(O, B, "op", _), L:text(O, Op).
operator(B, Op) :- sides(B, _, _), L:parent(_, B, "lhs", _), L:parent(O, B, "", 1), L:text(O, Op).
same(B, X, Op) :-
  sides(B, X, _),
  operator(B, Op),
  fixed(Op),
  L:node(B, Kind, _, _, _),
  !matchesRegex(Kind, "assign|let|binding|declaration|definition|match_expr").
${inMacro("same(N, _, _)")}
bare(X) :- same(_, X, _), L:node(X, Kind, _, _, 0), matchesRegex(Kind, "identifier|name|variable").
within_side(X, X) :- same(_, X, _).
within_side(X, C) :- within_side(X, P), L:parent(C, P, _, _).
% A call with its arguments, or of a function it names (Perl's \`shift || shift\`): Ruby's
% \`o.total\` is a call too, but reads an attribute.
calls(X) :-
  within_side(X, C),
  L:node(C, Kind, _, _, _),
  matchesRegex(Kind, "call|invocation|application|apply"),
  L:parent(A, C, _, _),
  L:node(A, ArgKind, _, _, _),
  matchesRegex(ArgKind, "argument|arguments|args").
calls(X) :-
  within_side(X, C),
  L:node(C, Kind, _, _, _),
  matchesRegex(Kind, "call|invocation|application|apply"),
  L:parent(_, C, "function", _).
found(File, Line) :-
  L:file(File),
  !generated(File),
  !matchesRegex(File, "${tests}"),
  same(B, X, Op),
  !calls(X),
  !broken(B),
  !in_macro(B),
  L:node(B, _, Line, _, _),
  !nan_bare(X, Op).
nan_bare(X, Op) :- bare(X), nan_check(Op).
${broken}
found(File, Line)
`,
  "self-assignment": `% A name or field assigned to itself: \`x = x\`, \`self.total = self.total\`.
%
% It changes nothing, so it's a slip for another name (\`this.x = x\`). lintbook's
% self-assignment; staticcheck SA4018, ESLint no-self-assign, clang -Wself-assign
% (RFD0025). Compound assignments (\`x += x\`) are left alone: they change the value.
${sides}
compound(A) :- sides(A, _, _), L:parent(O, A, "operator", _), L:text(O, Op), Op != "=".
same_assign(A) :-
  sides(A, _, _),
  L:node(A, Kind, _, _, _),
  matchesRegex(Kind, "assign"),
  !matchesRegex(Kind, "augmented|operator_assignment|compound"),
  !compound(A).
${inMacro("same_assign(N)")}
found(File, Line) :-
  L:file(File),
  !generated(File),
  same_assign(A),
  !broken(A),
  !in_macro(A),
  L:node(A, _, Line, _, _).
${broken}
found(File, Line)
`,
  "duplicate-condition": `% An \`if\`, \`else if\` chain that tests the same condition twice.
%
% The second branch can never run: the first one took every case it would. lintbook's
% ifs-same-cond; Clippy ifs_same_cond, clang-tidy bugprone-branch-clone (RFD0025). An \`if\`
% with an initializer (Go's \`if x := f(); x > 0\`) is left alone: its condition reads
% something new each time. So is a condition that calls something, as Clippy's does, and one
% after such a condition, which may change what it reads.
condition(I, C) :-
  L:parent(C, I, "condition", _),
  !L:parent(_, I, "initializer", _),
  L:node(I, K, _, _, _),
  !matchesRegex(K, "^preproc").
% The branch after \`I\` in its chain: its \`alternative\`, the \`if\` an \`else\` holds and
% nothing else (C's \`else_clause\`; an \`if\` among an \`else\`'s statements is a chain of its
% own), or an \`elif\` it holds.
next(I, J) :- condition(I, _), L:parent(J, I, "alternative", _), condition(J, _).
next(I, J) :-
  condition(I, _),
  L:parent(A, I, "alternative", _),
  L:node(A, AK, _, _, 1),
  matchesRegex(AK, "^else"),
  L:parent(J, A, _, _),
  condition(J, _).
% An \`elif\` whose grammar doesn't name its condition (Bash's) has it after the keyword.
condition(J, C) :-
  L:node(J, Kind, _, _, _),
  matchesRegex(Kind, "^(elif|elsif|else_if|elseif)"),
  !L:parent(_, J, "condition", _),
  L:parent(C, J, "", 1).
next(I, J) :-
  condition(I, _),
  L:parent(J, I, _, _),
  L:node(J, Kind, _, _, _),
  matchesRegex(Kind, "^(elif|elsif|else_if|elseif)"),
  condition(J, _).
member(I, I) :- next(I, _).
member(R, J) :- member(R, I), next(I, J).
in_chain(J) :- member(_, J).
tested(R, J, Shape) :- member(R, J), condition(J, C), L:shape(C, Shape), !cut(C).
% A condition the parser cut short, the node after it a unary operator's: Julia's grammar
% reads \`x <: T\` as \`x\`, then \`<: T\`.
cut(C) :-
  in_chain(I),
  condition(I, C),
  L:parent(C, I, "condition", N),
  L:parent(U, I, _, M),
  M = (N + 1),
  L:node(U, "unary_expression", _, _, _).
% Only inspect calls inside chains that actually have a duplicate condition pair.
dup_pair(R, I, J) :- tested(R, I, Shape), tested(R, J, Shape), I < J.
dup_chain(R) :- dup_pair(R, _, _).
dup_member(R, J) :- dup_chain(R), member(R, J).
% A condition that calls something may answer differently the second time, and change what
% the next one reads (C's \`errno\`).
calls(J) :- dup_member(_, J), condition(J, C), inside(C, X), L:node(X, K, _, _, _), matchesRegex(K, "call|invocation").
inside(C, C) :- dup_member(_, J), condition(J, C).
inside(C, X) :- inside(C, P), L:parent(X, P, _, _).
changed(R, I, J) :- dup_pair(R, I, J), dup_member(R, K), calls(K), I < K, K < J.
found(File, Line) :-
  L:file(File),
  !generated(File),
  dup_pair(R, I, J),
  !calls(J),
  !changed(R, I, J),
  !broken(R),
  L:node(J, _, Line, _, _).
${broken}
found(File, Line)
`,
  "assignment-in-condition": `% An assignment written as an \`if\`'s condition: \`if (x = y)\`.
%
% It's \`==\` with one \`=\` missing: the branch is taken whenever \`y\` is true, and \`x\` is
% overwritten. An assignment wrapped in a second pair of parentheses, \`if ((x = next()))\`,
% says it's on purpose, as clang's -Wparentheses and RuboCop's
% Lint/AssignmentInCondition read it, and so is Objective-C's \`if (self = [super init])\`
% (RFD0025).
plain(A) :-
  L:node(A, Kind, _, _, _),
  matchesRegex(Kind, "^assignment"),
  !compound(A),
  !initializer(A).
% Objective-C's \`if (self = [super init])\`, how an initializer is written (clang leaves it to
% -Widiomatic-parentheses, which is off).
initializer(A) :- L:parent(S, A, "left", _), L:text(S, "self").
compound(A) :- L:parent(O, A, "operator", _), L:text(O, Op), Op != "=".
found(File, Line) :-
  L:file(File),
  !generated(File),
  L:node(I, Kind, Line, _, _),
  matchesRegex(Kind, "^if"),
  L:parent(C, I, "condition", _),
  L:parent(A, C, _, _),
  plain(A).
found(File, Line) :-
  L:file(File),
  !generated(File),
  L:node(I, Kind, Line, _, _),
  matchesRegex(Kind, "^if"),
  L:parent(A, I, "condition", _),
  plain(A).
found(File, Line)
`,
  "identical-branches": `% Both branches of an \`if\`, or both values of a \`?:\`, are the same code.
%
% The condition then decides nothing, so one branch is a copy that was meant to change.
% Clippy if_same_then_else, clang-tidy bugprone-branch-clone, SonarQube S3923 (RFD0025).
% An \`else if\` isn't the same branch, and empty branches (\`{}\`) are left alone.
% The two branches of an \`if\`, or of a \`?:\`, as the grammar names them, each written as
% one node: Dart names each part of a \`?:\`'s branch \`consequence\` (\`s.take(1)\` is three),
% and PHP each \`elseif\` and \`else\` of an \`if\` its \`alternative\`.
arm_field("consequence").
arm_field("body").
arm_field("alternative").
fields(I, F, count(X)) :- arm_field(F), L:parent(X, I, F, _).
whole(I, X, F) :- L:parent(X, I, F, _), fields(I, F, 1).
whole(I, X, "alternative") :- L:parent(X, I, "alternative", _), L:node(X, K, _, _, _), matchesRegex(K, "^else").
arms(I, X, Y) :- whole(I, X, "consequence"), whole(I, Y, "alternative").
arms(I, X, Y) :- whole(I, X, "body"), whole(I, Y, "alternative").
% Kotlin's and Swift's, unnamed: the two blocks either side of an \`if\`'s \`else\`.
unnamed_arm_kind("block").
unnamed_arm_kind("statements").
unnamed_arm_kind("control_structure_body").
arms(I, X, Y) :-
  L:node(E, "else", _, _, _),
  L:parent(E, I, _, B),
  L:node(I, IK, _, _, _),
  matchesRegex(IK, "^if"),
  L:parent(X, I, _, A),
  A < B,
  L:node(X, K, _, _, _),
  unnamed_arm_kind(K),
  L:parent(Y, I, _, C),
  B < C,
  L:node(Y, K, _, _, _).
hollow(X) :- arms(_, X, _), L:node(X, K, _, _, 0), matchesRegex(K, "block|compound|body|then|else|statement|suite").
% The same code: the branches themselves, the one a wrapper holds (C's \`else_clause\`), or
% the one statement each holds (Ruby's \`then\` and \`else\`).
same(I) :- arms(I, X, Y), L:node(X, K, _, _, _), L:node(Y, K, _, _, _), L:shape(X, S), L:shape(Y, S), !hollow(X).
same(I) :-
  arms(I, X, Y),
  L:node(Y, YK, _, _, _),
  matchesRegex(YK, "^else"),
  L:node(X, K, _, _, _),
  L:parent(Z, Y, _, _),
  L:node(Z, K, _, _, _),
  L:shape(X, S),
  L:shape(Z, S),
  !hollow(X).
same(I) :-
  arms(I, X, Y),
  L:node(X, "then", _, _, 1),
  L:node(Y, "else", _, _, 1),
  L:parent(X1, X, _, _),
  L:node(X1, K, _, _, _),
  L:parent(Y1, Y, _, _),
  L:node(Y1, K, _, _, _),
  L:shape(X1, S),
  L:shape(Y1, S),
  !keyword(X1).
keyword(N) :- arms(_, X, _), L:parent(N, X, _, _), L:node(N, K, _, _, 0), L:text(N, K).
${broken}
found(File, Line) :-
  L:file(File),
  !generated(File),
  same(I),
  !broken(I),
  L:node(I, _, Line, _, _).
found(File, Line)
`,
  "stray-semicolon": `% A \`;\` right after \`if (...)\`, \`for (...)\` or \`while (...)\`, then a block.
%
% The \`;\` is the whole body, so the block after it isn't: it runs once, whatever the
% condition says. clang's -Wempty-body, Error Prone EmptyIf, PMD EmptyControlStatement
% (RFD0025). A \`for (...);\` with no block after it, which does its work in its header,
% is left alone.
semicolon(B) :- L:node(B, _, _, _, 0), L:text(B, ";").
hollow(S) :- L:parent(B, S, "body", _), semicolon(B).
hollow(S) :- L:parent(B, S, "consequence", _), semicolon(B).
found(File, Line) :-
  L:file(File),
  !generated(File),
  L:node(S, K, Line, _, _),
  matchesRegex(K, "^(if|while|for|foreach|enhanced_for|for_range)"),
  hollow(S),
  L:parent(S, P, _, I),
  L:parent(Next, P, _, J),
  J = (I + 1),
  L:node(Next, NK, _, _, _),
  matchesRegex(NK, "^(compound_statement|block|block_statement)$"),
  !broken(P).
${broken}
found(File, Line)
`,
  "constant-condition": `% An \`if\` whose condition is \`true\`, \`false\`, \`0\` or \`1\`, or a \`while\` whose is false.
%
% The branch always runs, or never does: a test left from debugging, or code switched off
% that should go. ESLint no-constant-condition, Clippy if-let-true, SonarQube S2583
% (RFD0025). \`while (true)\`, \`for (;;)\` and C's \`do { ... } while (0)\` are left alone:
% they loop for ever, or run once, on purpose. Off by default: most \`if (false)\` is
% written so (D checks that code compiles with it, and JavaCC writes \`if (true) return\`).
literal(V) :- L:node(V, _, _, _, 0), L:text(V, T), matchesRegex(T, "^(true|false|True|False|TRUE|FALSE|YES|NO|0|1)$").
literal(V) :- L:node(V, K, _, _, 0), matchesRegex(K, "^(true|false)$").
falsy(V) :- literal(V), L:text(V, T), matchesRegex(T, "^(false|False|FALSE|NO|0)$").
falsy(V) :- L:node(V, "false", _, _, 0).
% The condition, named so or written as one (D's \`if_condition\`), or what its parentheses
% hold: \`if (0)\`.
cond(I, C) :- L:parent(C, I, "condition", _).
cond(I, C) :- L:parent(C, I, _, _), L:node(C, K, _, _, _), matchesRegex(K, "^(if_)?condition$").
tested(C, C) :- cond(_, C).
tested(C, V) :- cond(_, C), L:node(C, K, _, _, 1), matchesRegex(K, "paren|condition"), L:parent(V, C, _, _).
found(File, Line) :-
  L:file(File),
  !generated(File),
  L:node(I, K, Line, _, _),
  matchesRegex(K, "^(if|elif|elsif|else_if|elseif|unless|conditional|ternary)"),
  cond(I, C),
  tested(C, V),
  literal(V),
  !misread(I),
  !typed(I).
found(File, Line) :-
  L:file(File),
  !generated(File),
  L:node(I, K, Line, _, _),
  matchesRegex(K, "^while"),
  cond(I, C),
  tested(C, V),
  falsy(V),
  !misread(I).
${broken}
misread(I) :- L:parent(I, P, _, _), broken(P).
% A \`?:\` in a \`typeof\` or \`decltype\`, which computes its branches' common type (D's and
% C++'s \`typeof(true ? a : b)\`) and never runs.
up(I, I) :- cond(I, C), tested(C, V), literal(V).
up(I, P) :- up(I, C), L:parent(C, P, _, _).
typed(I) :- up(I, P), L:node(P, K, _, _, _), matchesRegex(K, "typeof|decltype").
found(File, Line)
`,
  "unreachable-code": `% A statement right after a \`return\`, \`break\`, \`continue\` or \`throw\`.
%
% Nothing can reach it: the statement before it always leaves the block. It's code that
% was meant to run before the exit, or left behind by an edit. go vet's unreachable,
% ESLint no-unreachable, C#'s CS0162 (RFD0025). A label after it, a \`case\`, and a \`break\`
% after a \`return\` in a \`switch\` are left alone, and so is what follows a \`goto\`: it may
% jump into the very next statement (\`goto inside; for (;;) { inside: ... }\`).
exit_kind("return"). exit_kind("return_statement"). exit_kind("return_expression").
exit_kind("break"). exit_kind("break_statement"). exit_kind("break_expression").
exit_kind("continue"). exit_kind("continue_statement"). exit_kind("continue_expression").
exit_kind("throw"). exit_kind("throw_statement"). exit_kind("throw_expression").
exit_kind("next"). exit_kind("next_statement"). exit_kind("next_expression").
exit_kind("redo"). exit_kind("redo_statement"). exit_kind("redo_expression").
exit_kind("retry"). exit_kind("retry_statement"). exit_kind("retry_expression").
exit_kind("control_transfer_statement"). exit_kind("jump_expression").
exits(S) :- L:node(S, K, _, _, _), exit_kind(K).
block_kind("block"). block_kind("compound_statement"). block_kind("statement_list").
block_kind("statements"). block_kind("body_statement"). block_kind("then").
block_kind("else"). block_kind("do_block"). block_kind("case_statement").
block_kind("switch_section"). block_kind("block_statement"). block_kind("function_body").
% The statement, not its keyword (C's \`return_statement\` holds a \`return\`), written in a
% block, and not right after a macro's call, whose body it may be (\`KJ_IF_SOME(x, m) return
% x;\`).
exit_in_block(S, P, I) :- exits(S), L:parent(S, P, _, I), !exits(P), L:node(P, PK, _, _, _), block_kind(PK).
leaves(S) :- exit_in_block(S, _, _), !after_macro(S).
prev_of_exit(S, M) :- exit_in_block(S, P, I), L:parent(M, P, _, H), H = (I - 1).
after_macro(S) :- prev_of_exit(S, M), L:parent(C, M, _, 0), L:node(C, "call_expression", _, _, _), L:parent(F, C, "function", _), L:text(F, Name), matchesRegex(Name, "^[A-Z][A-Z0-9_]+$").
after_macro(S) :- prev_of_exit(S, C), L:node(C, "call_expression", _, _, _), L:parent(F, C, "function", _), L:text(F, Name), matchesRegex(Name, "^[A-Z][A-Z0-9_]+$").
expr_exit_kind("return_expression"). expr_exit_kind("throw_expression").
expr_exit_kind("break_expression"). expr_exit_kind("continue_expression").
leaves(S) :-
  L:node(R, K, _, _, _),
  expr_exit_kind(K),
  L:parent(R, S, _, 0),
  L:node(S, "expression_statement", _, _, _),
  L:parent(S, P, _, _),
  L:node(P, PK, _, _, _),
  block_kind(PK).
% The statement after \`S\`, past a comment.
follows(S, N) :- leaves(S), L:parent(S, P, _, I), L:parent(N, P, _, J), J = (I + 1).
follows(S, N) :-
  leaves(S),
  L:parent(S, P, _, I),
  L:parent(C, P, _, J),
  J = (I + 1),
  L:node(C, "comment", _, _, _),
  L:parent(N, P, _, K),
  K = (I + 2).
keyword(N) :- follows(_, N), L:node(N, K, _, _, 0), L:text(N, K).
% What isn't a statement of its own: a comment, a label, a \`case\`, a keyword that ends the
% block, a conditional compilation's \`#else\` (and what it holds), and what the parser
% couldn't read.
reachable(N) :- follows(_, N), L:node(N, K, _, _, _), matchesRegex(K, "comment|label|case|default|^else|^elsif|^when|^rescue|^ensure|^end$|preproc|directive|break_statement|^;$|^ERROR$").
% A statement that holds a \`case\` or a label can be jumped into: D's \`static if\` and
% \`foreach\` around a \`case\`, Duff's device.
held(N, N) :- follows(_, N).
held(N, C) :- held(N, P), L:parent(C, P, _, _).
reachable(N) :- held(N, C), L:node(C, K, _, _, _), matchesRegex(K, "label|case").
% Swift reads an expression on the line after a bare \`return\` as what it returns.
reachable(N) :- follows(S, N), L:node(S, "control_transfer_statement", _, _, 0), L:text(S, "return").
% A lone \`;\`, a bare block (C++'s \`return KJ_MAP(x, xs) { ... };\` reads so), and a macro's
% call (\`KJ_CASE_ONEOF(...)\`), which may expand to a label.
reachable(N) :- follows(_, N), L:text(N, ";").
reachable(N) :- follows(_, N), L:node(N, "compound_statement", _, _, _).
reachable(N) :- follows(_, N), L:parent(C, N, _, 0), L:node(C, "call_expression", _, _, _), L:parent(F, C, "function", _), L:text(F, Name), matchesRegex(Name, "^[A-Z][A-Z0-9_]+$").
reachable(N) :- follows(_, N), L:node(N, "call_expression", _, _, _), L:parent(F, N, "function", _), L:text(F, Name), matchesRegex(Name, "^[A-Z][A-Z0-9_]+$").
${broken}
found(File, Line) :-
  L:file(File),
  !generated(File),
  follows(S, N),
  !reachable(N),
  !keyword(N),
  L:parent(S, P, _, _),
  !broken(P),
  L:node(N, _, Line, _, _).
found(File, Line)
`,
  "duplicate-map-key": `% A key written twice in one map, hash, dictionary or mapping literal.
%
% The second value replaces the first, which is never read, or, in Swift, the literal
% crashes when it's built. Ruff F601, ESLint no-dupe-keys, yamllint key-duplicates,
% \`ruby -w\` (RFD0025). A key that calls something (\`[f()]\`) is left alone: it may differ
% each time.
keys(P, count(K)) :- L:parent(K, P, "key", _).
% A literal's keys: its pairs' (\`key: value\`), or, in Swift's dictionary, its own. A list of
% one-key dictionaries (\`[["a": 1], ["a": 2]]\`) isn't a literal of pairs.
key_of(M, K) :-
  L:parent(P, M, _, _),
  keys(P, 1),
  L:node(P, PK, _, _, _),
  !matchesRegex(PK, "literal"),
  L:parent(K, P, "key", _).
key_of(M, K) :- keys(M, N), N > 1, L:parent(K, M, "key", _).
inside(K, K) :- key_of(_, K).
inside(K, C) :- inside(K, P), L:parent(C, P, _, _).
computed(K) :- inside(K, C), L:node(C, Kind, _, _, _), matchesRegex(Kind, "call|invocation|application").
% A literal's keys by what's written, so two are paired only when they're the same: pairing
% every two of a mapping's keys first takes as long as its keys squared (a workflow's
% \`env:\` of hundreds).
keyed(M, S, K) :- key_of(M, K), L:shape(K, S).
found(File, Line) :-
  L:file(File),
  !generated(File),
  keyed(M, S, A),
  keyed(M, S, B),
  A < B,
  !computed(A),
  !broken(M),
  !listed(M),
  L:node(B, _, Line, _, _).
% Elixir's keyword lists, and a call's options (\`only: [f: 1, f: 2]\`), say a key as often as
% they like; only its maps (\`%{}\`) can't.
listed(M) :- L:node(M, "keywords", _, _, _), L:parent(M, P, _, _), L:node(P, PK, _, _, _), PK != "map_content".
${broken}
found(File, Line)
`,
  "invisible-unicode": `% A bidirectional control or zero-width character in code, a string or a comment.
%
% The code then reads differently from how it runs: Trojan Source, CVE-2021-42574. lintbook's
% invisible-characters; rustc's text_direction_codepoint, Ruff PLE2502 (RFD0025). The
% joiners (U+200C, U+200D) are left alone: scripts and emoji are written with them. So is a
% zero-width space in a comment, which is how a comment writes \`**/\` without ending, and
% one beside a letter of a script that writes no space between its words (Thai, Lao,
% Tibetan, Myanmar, Khmer, Tai, Balinese, Javanese): it's where a line of it may break.
% Rocket.Chat's Khmer and Lao translations have 327 lines of them.
% A text, not a comment's, with one of these characters in it.
code(File, Line, T) :-
  L:file(File), L:node(I, K, Line, _, 0), L:text(I, T), matchesRegex(T, "${invisible}"), !matchesRegex(K, "comment").
code(File, Line, T) :-
  L:file(File), L:text_line(I, Line, T), matchesRegex(T, "${invisible}"), L:node(I, K, _, _, _), !matchesRegex(K, "comment").
found(File, Line) :-
  code(File, Line, T),
  matchesRegex(T, "[\\x{202A}-\\x{202E}\\x{2066}-\\x{2069}\\x{2060}\\x{FEFF}]").
found(File, Line) :-
  code(File, Line, T),
  matchesRegex(T, "(^|[^${unspaced}])\\x{200B}([^${unspaced}]|$)").
found(File, Line) :-
  L:comment(_, _, T, File, Line),
  matchesRegex(T, "[\\x{202A}-\\x{202E}\\x{2066}-\\x{2069}]").
found(File, Line)
`,
  "hardcoded-secret": `% A credential written into the code: a key in a format its issuer gives it.
%
% Code is read, copied and pushed where keys mustn't be; an agent pasting one in is the
% costliest slip it makes. Only the issuers' own prefixes are matched (AWS's \`AKIA\`,
% GitHub's \`ghp_\`, a PEM private key's header), never a guess at what looks random, so
% the rule doesn't cry wolf (RFD0025). Tests, and AWS's documented \`EXAMPLE\` keys, are
% left alone.
% The files that aren't tests, and their texts that have an issuer's prefix in them: the
% patterns below are each one of these, and a file has few such texts.
scanned(File) :- L:file(File), !matchesRegex(File, "${tests}").
key(File, Line, T) :- scanned(File), L:node(I, _, Line, _, 0), L:text(I, T), matchesRegex(T, "${prefixes}").
key(File, Line, T) :- scanned(File), L:text_line(_, Line, T), matchesRegex(T, "${prefixes}").
key(File, Line, T) :- L:comment(_, _, T, File, Line), scanned(File), matchesRegex(T, "${prefixes}").
% A PEM private key: its header, then its body, in one text (\`"-----BEGIN ...-----\\nMIIE..."\`),
% in a later part of the same string, or on the next line. A header alone is code that
% writes or reads one.
found(File, Line) :-
  scanned(File),
  L:text(H, T),
  matchesRegex(T, "-----BEGIN ([A-Z]+ )?PRIVATE KEY-----"),
  L:parent(H, P, _, I),
  L:parent(B, P, _, J),
  I < J,
  L:text(B, Body),
  matchesRegex(Body, "^[A-Za-z0-9+/]{40}"),
  L:node(H, _, Line, _, _).
found(File, Line) :-
  key(File, Line, T),
  matchesRegex(T, "-----BEGIN ([A-Z]+ )?PRIVATE KEY-----([\\\\][rn]|[\\s\\x22'*#/])*[A-Za-z0-9+/]{40}").
found(File, Line) :-
  scanned(File),
  L:text_line(I, Line, T),
  matchesRegex(T, "-----BEGIN ([A-Z]+ )?PRIVATE KEY-----"),
  L:text_line(I, Next, B),
  Next = (Line + 1),
  matchesRegex(B, "^[\\s*#/\\x22']*[A-Za-z0-9+/]{40,}"),
  !matchesRegex(B, "-----").
found(File, Line) :-
  key(File, Line, T),
  matchesRegex(T, "(^|[^A-Z0-9])(AKIA|ASIA)[0-9A-Z]{16}([^A-Z0-9]|$)"),
  !matchesRegex(T, "EXAMPLE").
found(File, Line) :- key(File, Line, T), matchesRegex(T, "gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{60,}").
found(File, Line) :- key(File, Line, T), matchesRegex(T, "sk-(proj|ant)-[A-Za-z0-9_-]{20,}|xox[abprs]-[0-9A-Za-z-]{10,}").
found(File, Line) :- key(File, Line, T), matchesRegex(T, "[sr]k_live_[0-9A-Za-z]{20,}|AIza[0-9A-Za-z_-]{35}").
found(File, Line)
`,
};

const names = process.argv.slice(2);
// Packs whose frontend doesn't emit `L:text_line` (it isn't tree-sitter's): their
// rules read text and comments only.
const noLines = new Set(["rust", "python", "datalog", "spock"]);

for (const [pack, { prefix, rules: wanted }] of Object.entries(packs)) {
  if (names.length && !names.includes(pack)) continue;
  const dir = join("packs", pack, "rules");
  mkdirSync(dir, { recursive: true });
  for (const old of readdirSync(dir).filter((f) => f.startsWith("universal-"))) rmSync(join(dir, old));
  for (const rule of wanted) {
    let source = rules[rule];
    if (source.includes("!generated(File)")) source = source.replace(/\nfound\(File, Line\)\n$/, `\n${generated}\nfound(File, Line)\n`);
    if (noLines.has(pack)) {
      source = source.replace(/^(key|code)\(File, Line, T\) :-\s+(L:file|scanned)\(File\), L:text_line.*\n/m, "");
      source = source.replace(/^found\(File, Line\) :-\n  scanned\(File\),\n  L:text_line[\s\S]*?\.\n/m, "");
    } else {
      // A comment is a leaf of the tree, read with the code; \`L:comment\` would read a
      // block comment again, at its first line.
      source = source.replace(/^key\(File, Line, T\) :- L:comment.*\n/m, "");
    }
    writeFileSync(join(dir, `universal-${rule}.dl`), source.replaceAll("L:", `${prefix}:`));
  }
  console.log(`${pack}: ${wanted.join(", ")}`);
}
