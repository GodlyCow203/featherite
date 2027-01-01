//! Says in plain words what messages of javac mean and how to go on.

/// Parts of javac's messages with an explanation, as Markdown. The first one
/// that fits counts.
const KNOWN: [(&str, &str); 42] = [
    ("cannot find symbol", "Java doesn't know this name. Either it is written differently, it is missing an import, or it doesn't exist in this class or in this version of the library."),
    ("package system does not exist", "`System` is written with a large S."),
    ("does not exist", "No library of this project has this package. Check the import for typing mistakes, and whether the library is in the build file."),
    ("possible lossy conversion", "The value may be too large or too exact for this type, so something could get lost. Write a cast such as `(int) value` if that is fine, or use the larger type."),
    ("incompatible types: unexpected return value", "This method is `void`, so it can't return a value. Change its return type, or remove the value."),
    ("incompatible types: missing return value", "This method promises a value, so `return` needs one behind it."),
    ("incompatible types", "The value has another type than the place where it should go. Convert it, or change the type of the variable, parameter or method."),
    ("unreported exception", "This code can fail with an exception that Java wants to be handled. Put it into `try { } catch`, or add `throws` to the method."),
    ("is never thrown in body", "Nothing inside of this `try` can throw that exception, so this `catch` can go."),
    ("has already been caught", "A `catch` above already handles this exception. Put the more exact type first."),
    ("missing return statement", "The method promises a value, but one way through it ends without `return`. Often it is the case after an `if` or a loop."),
    ("missing return type", "A method needs a type before its name, such as `void`. For a constructor, the name has to be the same as the class."),
    ("invalid method declaration", "A method needs a type before its name, such as `void`. For a constructor, the name has to be the same as the class."),
    ("might not have been initialized", "There is a way to this place on which the variable never gets a value. Give it one where it is declared, or in every branch."),
    ("might already have been assigned", "A `final` variable gets its value exactly once, but this could be the second time."),
    ("cannot assign a value to final", "`final` means that the value never changes. Remove `final`, or use another variable."),
    ("effectively final", "Code in a lambda or inner class can only use variables that never change. Copy the value into a new variable before it."),
    ("is already defined", "There is another one with the same name here. Rename one of them, or remove the type in front if you meant the one that exists."),
    ("unreachable statement", "This code can never run, because something before it always leaves, such as `return`, `break`, `throw` or an endless loop."),
    ("cannot be referenced from a static context", "A `static` method belongs to the class and has no object. Make an object first and use that, or make the other member `static` too."),
    ("cannot be applied to given types", "The arguments don't fit. Compare their number, order and types with what is required."),
    ("no suitable", "None of the methods or constructors with this name takes these arguments. Compare their number, order and types."),
    ("is ambiguous", "Several fit equally well, so Java can't choose. Use the full name of the class, or a cast to make it clear."),
    ("does not override abstract method", "The class promises a method from its interface or superclass, but has no code for it. Write the method, or make the class `abstract`."),
    ("does not override or implement", "`@Override` says that this method replaces an inherited one, but there is none with this name and these parameters. Check them against the superclass."),
    ("attempting to assign weaker access", "A method can't be less visible than the one it replaces. Usually `public` is missing."),
    ("has private access", "`private` members can only be used inside of their own class. Look for a method that gives access to it, such as a getter."),
    ("has protected access", "`protected` members are only for subclasses and the same package."),
    ("is not public", "It can only be used inside of its own package."),
    ("should be declared in a file named", "A `public` class has to be in a file with the same name. Rename the class or the file."),
    ("duplicate class", "Two files declare the same class. Remove one of them, or check their `package` lines."),
    ("is abstract; cannot be instantiated", "An interface or abstract class is not complete, so `new` doesn't work with it. Use a class that implements it."),
    ("incomparable types", "These two types can never be equal, so comparing them makes no sense."),
    ("bad operand types", "This operator doesn't work with these types. For objects, use methods such as `equals` or `compareTo`."),
    ("cannot be dereferenced", "Simple values such as `int` have no methods or fields. Use the helper class, as in `Integer.toString(number)`."),
    ("reached end of file while parsing", "The file ends too early, so at least one `}` is missing."),
    ("not a statement", "This is only a value, and nothing happens with it. Maybe brackets for a call or an assignment are missing."),
    ("unclosed string literal", "The text has no second `\"` in this line."),
    ("illegal start of", "Java expected something else here. The mistake is often just before: a missing bracket, operator or `;`."),
    ("expected", "Something is missing here. The mistake can also be at the end of the line before."),
    ("unchecked", "Java can't verify the types of a generic class here. Write the type in `< >`, as in `List<String>`."),
    ("deprecated", "It still works, but its authors advise against using it. Its description usually says what to use instead."),
];

/// What `message` means, if it is a known one.
pub fn explain(message: &str) -> Option<&'static str> {
    let first = message.lines().next().unwrap_or_default();
    KNOWN.iter().find(|(part, _)| first.contains(part)).map(|(_, text)| *text)
}

/// The value behind `symbol:` or a similar word, without the alignment.
fn value<'a>(message: &'a str, name: &str) -> Option<&'a str> {
    message.lines().skip(1).find_map(|l| l.trim().strip_prefix(name)?.trim_start().strip_prefix(':')).map(str::trim)
}

/// One line that says what is wrong. "cannot find symbol" alone says nothing.
pub fn headline(message: &str) -> String {
    let first = message.lines().next().unwrap_or_default().trim();
    let symbol = value(message, "symbol").filter(|_| first.starts_with("cannot find symbol"));
    let Some(symbol) = symbol else { return first.to_owned() };
    match value(message, "location") {
        Some(place) => format!("cannot find {symbol} in {place}"),
        None => format!("cannot find {symbol}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_are_named() {
        let message = "cannot find symbol\nsymbol:   method foo(int)\nlocation: variable g of type Greeter";
        assert_eq!(headline(message), "cannot find method foo(int) in variable g of type Greeter");
        assert_eq!(headline("  ';' expected "), "';' expected");
        assert_eq!(headline("cannot find symbol"), "cannot find symbol");
        assert_eq!(headline(""), "");
    }

    #[test]
    fn exact_explanations_win() {
        let about = |m: &str| explain(m).unwrap_or_default();
        assert!(about("incompatible types: possible lossy conversion from double to int").contains("cast"));
        assert!(about("incompatible types: String cannot be converted to int").contains("another type"));
        assert!(about("package org.foo does not exist").contains("library"));
        assert!(about("';' expected").contains("missing"));
        assert!(explain("something new").is_none());
    }

    /// An entry behind a more general one would never be shown.
    #[test]
    fn every_entry_can_be_reached() {
        for (part, text) in KNOWN {
            assert_eq!(explain(part), Some(text), "{part}");
        }
    }
}
