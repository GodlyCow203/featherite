# Featherite design

Featherite is an IDE for people who keep it open all day. Java comes first. It should look
like a tool: quiet, exact and the same everywhere. When in doubt, leave it out.

## Surfaces

Two flat surfaces: one for the editor and one for everything around it. Thin
lines separate areas. There are no cards, shadows, pills or gaps between panels.

## Colour

One accent colour, for the open tab and the cursor. Selected rows and switched
on buttons are a lighter grey. Green starts a program, red means an error or
stop, blue marks edited lines. Code uses few colours, and class names have none,
so a file reads as text. They are softer than the colours of icons, because code
is looked at for hours.

There are three themes: Graphite, Midnight and Paper. In all of them text
reaches a contrast of at least 4.5:1, and `theme.rs` has a test for that.

## Type and icons

Inter 3.19 for the interface at 13, JetBrains Mono 2.304 for code. Later versions of
Inter have other letter shapes, so the version matters. Icons come from the
Phosphor set and are never mixed with another one. The one exception are Java
files: a cup until the project is loaded, then a crystal, a thin hexagon
with a light tint and the letter of what the file declares. Every icon button has a name
that shows as a tooltip and is read by screen readers.

## Grid

Rows are 24 high, tabs 36, panel titles 28, toolbar buttons 30 and buttons in
panel titles 24. Icons are 16, or 18 in the toolbar and side bars.

## Layout

- Toolbar: menu, project and branch on the left, run controls on the right.
- Side bars: icons that open and close panels, and settings below the project.
- Left: project files or changes. Right: assistant or Gradle.
- Bottom: console, debugger and problems share one dock, which keeps its height.
- Middle: searching opens a large box over the window, with a preview.
- Status bar: where the cursor is in the project and in the file.

Every panel has the same title row, with its actions as icons on the right.

## Words

Buttons say what happens. Errors say what went wrong and what to do next. Empty
panels say how to fill them.

## Checking

Small pictures hide problems that a large screen shows. Before a change to the
look is finished, draw it at full size with the `real_size_picture` test.
