![Featherite, a light and fast IDE for Java and more](assets/art/banner.svg)

Featherite is an IDE written from scratch in Rust. It is made for every kind of Java project: applications,
libraries, Spring Boot services, bots and Minecraft plugins. It opens Gradle and Maven projects, understands your code
and the libraries you use, and comes as a single program of about 20 MB. It needs no Java to run itself.

Java is the language it really understands. More than 20 others have colours so far, and some of them may
get more than that later.

It is an early version for Linux. Everything below works today, and [what is missing](#what-is-missing) is
listed too.

![A Java class in Featherite, with suggestions for a stream](assets/art/screenshot.png)

### ![Write code](assets/art/write.svg)

- **Suggestions** for your classes, the JDK and every library of the project, with imports added for you. What
  fits the place and what you used last comes first.
- **Go to declaration** with `Ctrl+click`, also into libraries. Classes without sources are decompiled.
  On a package, it opens the folder among the libraries.
- **Find usages** with `Alt+F7`, which knows what a name belongs to and lists places it is not sure about.
- **Rename** a class, method, field or variable in the whole project, including its file and `plugin.yml`. One
  undo takes it all back, and it refuses when a rename would break the code.
- **Hints under the mouse** show the description of a class or method, also from libraries and the JDK.
- **Parameters** of a call are shown while you write it, and `Alt+Enter` fixes the problem at the cursor.
- **Format code** with `Ctrl+Alt+L`, and remove unused imports with `Ctrl+Alt+O`.
- **Checks while you type:** Featherite works out the type of every expression, with generics and lambdas, and
  follows every way through the code. It finds wrong types and arguments, missing returns, variables without a
  value, unhandled exceptions, dead code and more. Each comes with its reason, and often with a fix.
- **The real Java compiler** looks at a file after it was saved, so nothing slips through.
- **Templates:** `sout`, `fori`, `names.for`, `value.var`, and methods to override.
- **More than Java:** colours for Kotlin, Groovy, JavaScript, TypeScript, Python, C, C++, C#, Go, Rust, Lua,
  SQL, CSS, HTML, shell scripts, Dockerfiles and more. YAML, JSON, TOML and XML are checked for mistakes too.
- **Gradle scripts** get suggestions for modules, blocks and the libraries in your Gradle cache.
- **Search** the whole project in one box, with a preview of every match.
- **Arabic** and other text from right to left is joined, ordered and edited the way it is read.
- **PNG pictures** open in a tab, with sharp pixels for textures.
- **Other files** can be read as well: compiled classes, packed logs, old encodings, Minecraft data such as
  `level.dat`, and the bytes of everything else.
- Files save themselves. Changes can be reviewed and committed with Git.

### ![Build, run and debug](assets/art/run.svg)

- Run any Gradle task or Maven goal, run it again with one click, and follow it in the console.
- Errors from the build open the right line.
- The debugger has breakpoints, steps and variables.
- A terminal with your own shell sits next to the console.
- **New projects** in ten kinds: Java applications, libraries, command line tools, desktop apps with Swing or
  JavaFX, Spring Boot, small web servers, Discord bots, and Paper and Velocity plugins. You see the files before
  they are made.
- Switch Git branches or start a new one at the top of the window.

### Plugins

Fourteen plugins bring kinds of files, short names for code, and libraries for your build: JUnit and Mockito,
Spring Boot, Lombok, databases, JSON, logging, GitHub, Docker, JavaFX, Discord bots, code quality, benchmarks,
useful libraries, and Minecraft with a test server by [run-task](https://github.com/jpenilla/run-task).

Plugins for Featherite hold only templates and rules. They can't run programs on your computer.

### ![Made to be driven by an AI](assets/art/ai.svg)

Featherite has more than 70 commands for an AI, from opening a file to using the debugger. They are offered through the
Model Context Protocol, so Claude Code and other clients can use the same window that you see:

```sh
claude mcp add featherite -- featherite --mcp /path/to/your/project
```

The project has to be open in Featherite. You choose in the chat what an AI may do: **look**, **edit**, or
**edit and run**. It can only look until you change that.

**Ask AI** (`Ctrl+Shift+A`) answers questions about your code inside the window. It uses the `claude` program,
so Claude Code has to be installed and signed in.

### ![Get started](assets/art/start.svg)

You need [Rust](https://rustup.rs) to build Featherite, and a JDK for your own projects.

```sh
git clone https://github.com/GodlyCow203/featherite
cd featherite
./install.sh
```

This adds Featherite to your app menu. `./install.sh remove` takes it out again. You can also start it with a
project:

```sh
featherite ~/projects/MyPlugin
```

| Shortcut | What it does |
|---|---|
| `Ctrl+P` or `Shift` twice | Find a file or an action |
| `Ctrl+Shift+F` | Search the project |
| `Ctrl+Space` | Show suggestions |
| `Ctrl+B` or `Ctrl+click` | Go to the declaration |
| `Alt+F7` | Find usages |
| `Shift+F6` | Rename |
| `Alt+Enter` | Fix the problem at the cursor |
| `F2` | Next problem |
| `Ctrl+Alt+L` | Format code |
| `Ctrl+F12` | Structure of the file |
| `Ctrl+G` | Go to a line |
| `Alt+Shift+Up`, `Alt+Shift+Down` | Move lines |
| `Alt+Insert` | New class, file or folder |
| `Ctrl+/` | Comment or uncomment |
| `Ctrl+R` | Run |
| `Ctrl+Shift+R` | Run the last one again |
| `Ctrl+Alt+S` | Settings, where all shortcuts can be changed |

There are three themes: Graphite, Midnight and the white Paper.

## What is missing

- Renaming packages, folding code and several cursors at once
- Parameter names inside of calls
- Maven projects, apart from editing their files
- Windows and macOS

## For developers

`cargo test` runs all tests. The window is tested without opening one, and the pictures in
`crates/featherite/tests/snapshots` show what it has to look like. [DESIGN.md](DESIGN.md) explains the look,
and `assets/art/art.py` draws the icon and the banners.

Featherite uses the fonts Inter, JetBrains Mono and Noto Sans Arabic, and icons from Phosphor. Their licences
are in `crates/featherite/assets/fonts`.

## Licence

Apache 2.0 with the [Commons Clause](LICENSE). In short:

- You can use Featherite for everything, also at work and for programs that you sell.
- You can fork it, change it and share your version.
- Keep the [NOTICE](NOTICE) with the credits, and say what you changed.
- You can't sell Featherite itself, or a product that is mostly Featherite.

This makes the source available to everybody, but it is not "open source" by the official definition. Only the
text in [LICENSE](LICENSE) counts.
