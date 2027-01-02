//! Small pieces of code, and what should be said about them.

use std::path::Path;

use crate::{
    checks::{Problem, Severity},
    infer::{tests::LIBRARY, Code},
    syntax::JavaParser,
    workspace::tests::project,
};

const MORE: &[(&str, &str)] = &[
    ("ex1", "package java.lang; public class Throwable { public String getMessage() {} }"),
    ("ex2", "package java.lang; public class Exception extends Throwable { public Exception() {} public Exception(String s) {} }"),
    ("ex3", "package java.lang; public class RuntimeException extends Exception { public RuntimeException() {} public RuntimeException(Throwable t) {} }"),
    ("ex4", "package java.io; public class IOException extends Exception { public IOException() {} }"),
    ("ex5", "package java.lang; public class Error extends Throwable { }"),
    ("cl", "package java.lang; public interface AutoCloseable { void close() throws Exception; }"),
    ("bo", "package java.lang; public final class Boolean { }"),
    ("en", "package java.lang; public abstract class Enum<E extends Enum<E>> { public final String name() {} protected Enum(String n, int o) {} }"),
    ("re", "package java.lang; public abstract class Record { public abstract String toString(); }"),
    ("ru", "package java.lang; public interface Runnable { void run(); }"),
    ("cm", "package java.lang; public interface Comparable<T> { int compareTo(T o); }"),
    ("op", "package java.util; public class Optional<T> { public static <T> Optional<T> of(T t) {} public static <T> Optional<T> empty() {} public <U> Optional<U> map(java.util.function.Function<? super T, ? extends U> f) {} public T orElse(T t) {} public T get() {} }"),
    ("hm", "package java.util; public class HashMap<K, V> implements Map<K, V> { public V get(K k) {} public java.util.List<Map.Entry<K, V>> entries() {} }"),
    ("su", "package java.util.function; public interface Supplier<T> { T get(); }"),
    ("pr", "package java.util.function; public interface Predicate<T> { boolean test(T t); }"),
    ("co", "package lib; public class Tools { public static <T> java.util.Comparator2<T> by(java.util.function.Function<? super T, ? extends Object> f) {} public static <T> java.util.List<T> both(java.util.List<T> a, java.util.List<T> b) {} public static <K, V> java.util.Map<K, java.util.List<V>> group(java.util.List<V> all, java.util.function.Function<? super V, ? extends K> f) {} public static <T> T id(T t) {} public static void run(Runnable r) {} public static <T> T run(java.util.function.Supplier<T> s) {} }"),
    ("c2", "package java.util; public interface Comparator2<T> { int compare(T a, T b); default Comparator2<T> reversed() { return null; } }"),
    ("te", "package lib; public final class Text { public static int count; private int secret; public final int size = 1; public boolean isEmpty() {} public int size() {} public static Text of(String s) {} public void add(int n, String s) {} public void add(Text t) {} public void read() throws java.io.IOException {} public int length; private void hidden() {} }"),
    ("sh", "package lib; public abstract class Shape { public abstract double area(); protected void grow() {} public final void stay() {} }"),
];

pub(crate) fn problems(src: &str) -> Vec<Problem> {
    let mut files = LIBRARY.to_vec();
    files.extend(MORE);
    files.push(("T.java", src));
    let ws = project(&files);
    let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
    let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), src, &tree);
    super::check(&code).problems
}

fn errors(src: &str) -> Vec<(String, String)> {
    let all = problems(src).into_iter().filter(|p| p.severity == Severity::Error);
    all.map(|p| (src[p.range].to_owned(), p.message)).collect()
}

fn class(body: &str) -> String {
    format!("import java.util.*; import java.util.function.*; import java.io.IOException; import lib.*; class T {{ int count; static int total; final int fixed = 1; void go() {{ }} static void run(int n, String s, Text text, List<String> names, double d, Map<String, Integer> map) {{ {body} }} }}")
}

fn found(body: &str) -> Vec<(String, String)> {
    errors(&class(body))
}

fn fine(body: &str) {
    assert_eq!(found(body), [], "{body}");
}

fn one(body: &str, mark: &str, message: &str) {
    assert_eq!(found(body), [(mark.to_owned(), message.to_owned())], "{body}");
}

#[test]
fn variables_keep_their_value_in_nested_loops() {
    fine("for (int a = 0; a < n; a++) { for (int b = 0; b < n; b++) { for (int c = 0; c < n; c++) { if (a == b) continue; for (int e = 0; e < n; e++) { int f = e; if (f > 1 && e < 2) return; } } } } for (int e = 0; e < n; e++) { }");
}

#[test]
fn type_arguments_are_worked_out() {
    for body in [
        "List<String> a = new ArrayList<>(); List<String> b = List.of(); List<Object> c = List.of(1, \"a\");",
        "Set2<String> a = Tools.id(new Set2<>()); String b = Tools.id(s); int c = Tools.id(n);",
        "List<String> a = Tools.both(new ArrayList<>(), List.of()); String b = Tools.both(names, names).get(0);",
        "String a = Optional.of(s).map(x -> x.trim()).map(x -> { return x + 1; }).orElse(null);",
        "int a = Optional.of(s).map(String::length).get(); Integer b = names.stream().map(x -> x.length()).toList().get(0);",
        "Map<Integer, List<String>> a = Tools.group(names, String::length); Map<Integer, List<String>> b = Tools.group(names, x -> x.length());",
        "Map<String, List<Integer>> a = new HashMap<>(); a.get(s).get(0).compareTo2(); ",
        "Comparator2<String> a = Tools.by(String::length); Comparator2<String> b = Tools.by(x -> x.length());",
        "for (Map.Entry<String, Integer> e : map.entries()) { int a = e.getValue(); String b = e.getKey(); }",
        "for (var e : map.entries()) { String b = e.getKey().trim(); }",
        "Runnable a = () -> { }; Supplier<String> b = () -> s; Predicate<String> c = String::isEmpty2;",
        "String a = Tools.run(() -> s); Tools.run(() -> { total = 1; }); int b = Tools.run(() -> { return 1; });",
        "List<? extends Object> a = names; Object b = a.get(0); List<?> c = a; Object e = c.get(0);",
        "String a = n > 1 ? s : null; long b = n > 1 ? 1 : 2L; Object c = n > 1 ? 1 : s; List<String> e = n > 1 ? names : List.of();",
        "Function<String, Function<String, Integer>> f = a -> b -> a.length() + b.length();",
    ] {
        // Names that the small library here does not have.
        let wrong: Vec<_> = found(body).into_iter().filter(|(w, _)| !w.ends_with('2')).collect();
        assert_eq!(wrong, [], "{body}");
    }
}

#[test]
fn generic_types_that_do_not_fit() {
    one("List<Object> a = names;", "names", "Needs List<Object>, but this is List<String>");
    one("List<Integer> a = List.of(s);", "List.of(s)", "Needs List<Integer>, but this is List<String>");
    one("int a = names.get(0);", "names.get(0)", "Needs int, but this is String");
    one("Supplier<String> a = () -> n;", "n", "Needs String, but this is int");
    one("Runnable a = x -> { };", "x", "This lambda needs 0 parameters, not 1");
    one("Function<String, Integer> a = x -> x.trim();", "x.trim()", "Needs Integer, but this is String");
    one("names.forEach(x -> x.trimm());", "trimm", "There is no method 'trimm' in String");
    one("names.stream().map(x -> x.length()).forEach(y -> y.trim());", "trim", "There is no method 'trim' in Integer");
    one("Object a = () -> { };", "() -> { }", "A lambda can't be Object");
    one("Map<String> a = null;", "<String>", "'Map' needs 2 types, not 1");
    one("List<int> a = null;", "int", "int can't be used in < >");
    one("for (int x : names) { }", "int", "The loop gives String, not int");
    one("for (String x : n) { }", "n", "A loop can't go through int");
    one("Function<String, Integer> a = Text::of;", "Text::of", "Needs Integer, but this gives Text");
    one("Supplier<Text> a = Text::nothing;", "nothing", "'nothing' does not fit here");
}

#[test]
fn patterns_bring_their_variables() {
    fine("Object o = s; if (o instanceof String a && a.length() > 1) { a.trim().length(); } else { } if (!(o instanceof String b)) { return; } total = b.length();");
    fine("Object o = s; boolean a = o instanceof String b ? b.isEmpty2() : o instanceof Text c && c.isEmpty();".replace(".isEmpty2()", ".length() > 1").as_str());
    one("Object o = s; if (o instanceof String a || a.length() > 1) { }", "a", "Cannot find 'a'");
    one("Object o = s; if (o instanceof String a) { } total = a.length();", "a", "Cannot find 'a'");
    one("if (s instanceof Text) { }", "s instanceof Text", "String can never be Text");
}

#[test]
fn every_value_needs_a_case() {
    let of = |body: &str| format!("sealed interface S permits A, B {{ }} record A(int x, S y) implements S {{ }} enum B implements S {{ ONE, TWO }} class T {{ int f(S s, B b, Object o) {{ {body} }} }}");
    for body in [
        "return switch (s) { case A a -> 1; case B c -> 2; };",
        "return switch (b) { case ONE -> 1; case TWO -> 2; };",
        "return switch (s) { case A(int x, A y) -> 1; case A(var x, B y) -> 2; case B c -> 3; };",
        "return switch (o) { case String t when t.length() > 1 -> 1; case null -> 2; default -> 3; };",
        "switch (b) { case ONE: break; } return 1;",
        "switch (s) { case A a: return 1; case B c: return 2; }",
    ] {
        assert_eq!(errors(&of(body)), [], "{body}");
    }
    for body in [
        "return switch (s) { case A a -> 1; };",
        "return switch (b) { case ONE -> 1; };",
        "return switch (s) { case A(int x, A y) -> 1; case B c -> 3; };",
        "return switch (o) { case String t -> 1; };",
        "switch (s) { case A a -> { } } return 1;",
    ] {
        let found: Vec<String> = errors(&of(body)).into_iter().map(|e| e.1).collect();
        assert_eq!(found, ["The switch does not cover everything"], "{body}");
    }
    let found = errors(&of("return switch (o) { case Object a -> 1; case String b -> 2; };"));
    assert_eq!(found[0].1, "A case above takes this already");
}

#[test]
fn values_come_before_they_are_used() {
    for body in [
        "int a; if (n > 1) a = 1; else a = 2; total = a;",
        "int a; while (true) { a = 1; break; } total = a;",
        "int a; try { a = 1; } finally { } total = a;",
        "int a; boolean b = n > 1 && (a = n) > 2 && a > 1;",
        "int a; switch (n) { case 1: a = 1; break; default: a = 2; } total = a;",
        "int a = switch (n) { case 1 -> 1; default -> { int b = 2; yield b; } };",
        "final int a; a = 1; Runnable r = () -> { total = a; };",
        "int a = 1; Runnable r = () -> { total = a; }; r.run();",
        "for (int i = 0; i < n; i++) { final int a; a = i; total = a; }",
    ] {
        fine(body);
    }
    one("int a; if (n > 1) a = 1; total = a;", "a", "'a' has no value yet");
    one("int a; try { a = 1; } catch (RuntimeException e) { } total = a;", "a", "'a' has no value yet");
    one("final int a = 1; a = 2;", "a", "'a' is final");
    one("final int a; a = 1; a = 2;", "a", "'a' may have a value already");
    one("final int a; while (n > 1) { a = 1; }", "a", "'a' may have a value already");
    one("int a = 1; a = 2; Runnable r = () -> { total = a; };", "a", "'a' changes, so it can't be used in here");
    one("int a = 1; Runnable r = () -> { a = 2; };", "a", "'a' can't be changed in here");
}

#[test]
fn final_fields_get_one_value() {
    let of = |src: &str| -> Vec<(String, String)> { errors(src) };
    for src in [
        "class T { final int a; T() { a = 1; } T(int b) { this(); } }",
        "class T { final int a; { a = 1; } static final int B; static { B = 2; } }",
        "class T { final int a; T(boolean c) { if (c) { a = 1; return; } this.a = 2; } }",
        "record T(int a) { T { if (a < 0) a = 0; } }",
    ] {
        assert_eq!(of(src), [], "{src}");
    }
    assert_eq!(of("class T { final int a; }"), [("a".into(), "'a' never gets a value".into())]);
    assert_eq!(of("class T { final int a; T(boolean c) { if (c) a = 1; } }"), [("a".into(), "'a' never gets a value".into())]);
    assert_eq!(of("class T { final int a; T() { a = 1; a = 2; } }"), [("a".into(), "'a' may have a value already".into())]);
}

#[test]
fn classes_keep_their_promises() {
    let of = |src: &str| -> Vec<String> { errors(src).into_iter().map(|e| e.1).collect() };
    for src in [
        "class T extends lib.Shape { public double area() { return 1; } }",
        "interface A { int f(); } interface B extends A { default int f() { return 1; } } class T implements B { }",
        "class T { void f() { class L { int x; L next; } L a = new L(); a.next.x = 1; record P(int q) { } int b = new P(1).q(); } }",
        "class T { Object o = new lib.Shape() { public double area() { return help(); } double help() { return 2; } }; }",
        "enum T { A { int f() { return 1; } }, B { int f() { return 2; } }; abstract int f(); }",
        "class T<E extends Comparable<E>> { E best; boolean f(E e) { return best.compareTo(e) > 0; } static <X> X g(X x) { return x; } }",
        "abstract class T { protected abstract Object f(); } class U extends T { public String f() { return null; } }",
    ] {
        assert_eq!(of(src), Vec::<String>::new(), "{src}");
    }
    for (src, message) in [
        ("class T extends Runnable { }", "'Runnable' is an interface"),
        ("class T implements lib.Shape { }", "'Shape' is a class"),
        ("class T extends lib.Text { }", "'Text' is final"),
        ("class T extends T { }", "'T' would extend itself"),
        ("class T { void f() { } void f() { } }", "'f' with these parameters exists already"),
        ("class T { int a; String a; }", "The field 'a' exists already"),
        ("class T { private public int a; }", "'public' and 'private' don't go together"),
        ("class T { void f(); }", "'f' has no code"),
        ("class T { transient void f() { } }", "'transient' can't stand here"),
        ("class T implements Runnable { void run() { } }", "'run' has to be public"),
        ("class T extends lib.Shape { public int area() { return 1; } }", "'area' has to return double"),
        ("class T { @Override public void run() { } }", "'run' overrides nothing"),
        ("class A { A(int x) { } } class T extends A { T() { } }", "'A' has no constructor without arguments"),
        ("class T { Runnable r = new Runnable() { }; }", "This Runnable has to implement run() from Runnable"),
        ("class T { void f() { break; } }", "'break' is not in a loop or switch"),
        ("class T<E> { E[] a = new E[2]; }", "There can't be an array of E"),
    ] {
        assert_eq!(of(src), [message], "{src}");
    }
}

#[test]
fn unfinished_code_does_not_hide_the_rest() {
    let src = class("String a = n; \n foo(\n");
    let all = errors(&src);
    assert!(all.contains(&("n".to_owned(), "Needs String, but this is int".to_owned())), "{all:?}");
    // What is being written could be anything.
    let src = "class T { void f() { Strin x = ; x.foo(); int y = x. ; } }";
    assert!(errors(src).iter().all(|e| !e.1.contains("foo")), "{:?}", errors(src));
}
