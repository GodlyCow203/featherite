# Featherite design

Featherite is a Java IDE for people who keep it open all day next to a game
server. It should feel light: little chrome, quick answers, nothing moving on
its own.

## Surfaces

The window is a dark canvas with separate panes on it. Panes have rounded
corners and never touch, so it is always clear what belongs together. Bars with
buttons lie directly on the canvas and have no box of their own.

## Colour

Teal marks what is selected, green starts a program, and red means an error or
stop. Ember orange is Featherite's own colour: it marks where you are, which is
the cursor, the open tab and the panels that are switched on.

There are three themes: Graphite, Midnight and Paper. In all of them text
reaches a contrast of at least 4.5:1, and `theme.rs` has a test for that.

## Type

Inter for the interface and JetBrains Mono for code, which is what most people
who write Java are used to. Both are free to bundle.

## Icons

All icons are drawn in `icons.rs` on a 16 by 16 grid. Java files are a cut
crystal, for the mineral in the name. Every icon button has a name that shows
as a tooltip and is read by screen readers.

## The spine

A thin line runs between line numbers and code, like the shaft of a feather.
Lines changed since the last commit grow slanted barbs from it. It is the only
ornament in the window, and it carries information.

## Layout

The layout is the one Java developers know, so nothing has to be learned again.

- Toolbar: project and branch on the left, the file finder in the middle, run
  controls on the right.
- Side bars: icons that open and close panels.
- Left: project files or changes.
- Bottom: one dock that console, debugger, problems and search results share.
- Right: the assistant.
- Bar at the bottom: where the open file is, problems, and the cursor position.

On a screen with very small pixels and no system scaling, everything is drawn
one and a half times as large.

## Words

Buttons say what happens: "Load libraries", not "Sync". Errors say what went
wrong and what to do next. Empty panels say how to fill them.

## Checking

Small pictures hide problems that a large screen shows. Before a change to the
look is finished, draw it at full size with the `real_size_picture` test.
