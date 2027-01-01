# Featherite design

Featherite is a Java IDE for people who keep it open all day next to a game
server. It should feel light: little chrome, quick answers, nothing moving on
its own.

## Colour

Iron-blue neutrals carry the whole window. Rust orange has one meaning: *you
are here, or this is the main action*. It marks the cursor, the open tab and
the Run button, and nothing else. Code colours are their own set and never use
rust orange.

All text reaches a contrast of at least 4.5:1 on the surface it is drawn on.
`theme.rs` has a test for that.

## Type

Atkinson Hyperlegible Next for the interface and Atkinson Hyperlegible Mono for
code. The family was drawn so that similar characters stay apart (`l 1 I`,
`O 0`), which is what reading code is about.

## The spine

A thin line runs between line numbers and code, like the shaft of a feather.
Lines changed since the last commit grow slanted barbs from it. It is the only
ornament in the window, and it carries information.

## Layout

- Top bar: project, then what can be done with it.
- Left: files, outline or changes.
- Bottom: one dock that console, problems, search and the debugger share.
- Right: the assistant.

Panels that are not in use are closed. No panel opens by itself, except the
console when a run fails.

## Words

Buttons say what happens: "Load libraries", not "Sync". Errors say what went
wrong and what to do next. Empty panels say how to fill them.
