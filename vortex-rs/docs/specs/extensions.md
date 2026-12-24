# Extensions: a design note

Status: a proposal. Nothing here is built. Running other people's code is a security
decision, so it needs a yes from the owner of the port before anyone starts.

## What upstream does

A Vortex extension is a folder with `info.json` and `index.js`. Vortex downloads it from
Nexus Mods (`extension_manager/`), loads it with `require` in the renderer
(`ExtensionManager.ts`) and calls its `init(context)`. From then on it is Vortex: it can
read and change every file the user can, start programs, use the network and read
Vortex's state, account tokens included. There is no sandbox and no permission question.
Even the check of what an extension depends on runs its code (`installExtension.ts`).

The port has no extensions. All of the bundled game extensions are compiled in, most of
them as rows of one table (`games/generic/table.rs`). So the question is only how a user
gets something the port does not ship. Mostly that is a game: what upstream's catalogue
adds beyond games (themes, translations, dashlets) the port covers in other ways or
without code. Themes and `locales` folders are data already.

How much of a game is data? Of the 86 bundled game extensions here, 25 only register the
game (store ids, required files, executable, mod folder), and 62 (those
included) register nothing but the game, mod types, installers and state migrations. The others add load
orders, settings, pages or steps around a deployment. This was counted from the
`context.register…` calls, so it says what kind of thing is needed, not how hard it is.

## The ways

### A. No extensions (as now)

New games are added to the table in a pull request.

- **Cost:** none now. Each game waits for a maintainer and a release.
- **Risk:** the lowest. Only reviewed code runs.
- **Loses:** games nobody has sent in, and private or unusual setups.

### B. Game definitions as data

A file such as `<data folder>/games/<id>.json` holds what a `GameDef` row holds: names, Nexus
domain, store ids, required files, executables, the mod folder, tools and mod types.
Installers are chosen from a fixed list with parameters ("the folder that holds `*.pak`
goes to `Paks/~mods`", "keep everything below `BepInEx`"), not written.

- **Cost:** medium (M in `PARITY.md`). `GameDef` holds `&'static` data and function
  pointers, so it needs an owned twin, a parser with good messages, and a small rule
  language for installers with its own tests. No new crates.
- **Risk:** low, but not zero. A file could name a mod folder outside the game, a program
  as a "tool", or a folder to create. So paths must stay inside the game or the user
  folders `Loc` knows, `..`, absolute paths and links out of there are refused, start
  parameters and environment variables are shown before the first use, a file can never
  replace a built-in game, and there are no registry keys, scripts or network addresses.
- **Loses:** anything that needs logic: load orders in a game's own format, merging,
  generated files.

### C. Sandboxed WebAssembly

An extension is a `.wasm` module, run by an engine such as `wasmtime` or `wasmi`. It gets
only the functions the port hands it: "here is the list of files, answer with
instructions". It cannot open files or connections itself.

- **Cost:** high (L, then upkeep). The interface has to be designed, versioned,
  documented and kept stable for authors. A new, large dependency (none is in the lock
  file today). Limits on time and memory, and a way to explain errors. Authors must write
  new code, as no upstream extension runs in it: those are JavaScript against Node,
  React and Redux.
- **Risk:** medium. The sandbox holds back code, not bad answers: an installer that may
  put files into a game folder can put a harmful DLL there, just like a mod can. Flaws in
  the engine and too generous host functions are the rest.
- **Gains:** real logic (installers, load orders) without trusting the author with the
  computer.

### D. Upstream's extensions as they are

A JavaScript engine plus a copy of upstream's API, so that existing extensions work.

- **Cost:** very high, and never finished. They use Node's modules, native addons, React
  components and the exact shape of Vortex's state.
- **Risk:** the highest, the same as upstream's: any extension owns the user's account.

Native plug-ins (`.dll`, `.dylib`) have D's risk, plus crashes and one build for each
system. They are not worth a section of their own.

## Side by side

| | Work | Trust needed in the author | Covers |
| --- | --- | --- | --- |
| A. None | none | none | what is built in |
| B. Data | medium | little: paths are checked | simple games, many of the missing ones |
| C. WebAssembly | large, then upkeep | some: bad answers, not bad code | most games, no pages |
| D. JavaScript | open-ended | full | in theory everything |

## Recommendation

**B, and only that for now.** It covers what is probably the most common wish (a game that is
not in the list), and a person can check a definition by reading it, because it is a page of data. It
also makes C cheaper later: the list of what definitions cannot say becomes the list of
functions a sandbox would need. Don't build C before at least a few real games have
failed on B. Don't build D.

If the answer is yes, in this order:

1. Read definitions from the data folder only. No downloading, no catalogue. The user
   puts the file there, or picks it with "Add game from file…", which shows what the
   definition will do (folders, program, parameters) and asks.
2. Move ten rows of `table.rs` to files in the tests, and check that both forms give the
   same result for the same archives. This proves the format is big enough.
3. Mark such games "Added by you" on the Games page and in the support bundle.
4. Only then think about sharing. A catalogue brings its own questions: who reviews,
   who signs, how a bad file is withdrawn.

## Questions for the owner

- Is B wanted at all, or is "send a pull request" enough for now?
- May a definition name tools and start parameters, or only the game's own executable?
  "No" is safer and loses little.
- Should a definition in the data folder ever be fetched from the internet? This note
  assumes not.
