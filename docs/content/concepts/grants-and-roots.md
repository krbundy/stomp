+++
title = "Grants, roots and directories"
description = "How stomp decides which grant a file counts toward."
weight = 10
+++

stomp answers one question for every byte you store and every hour you
compute: which grant does it belong to? It answers it with three ideas.

## Roots

A **root** is a top-level directory stomp manages, usually your home
directory. You can have several, for example your home and a project space:

```toml
[general]
roots = ["~", "/project/rivera/alex"]
```

Everything under a root is counted somewhere: either toward a grant, or as
**unassigned**. Roots can't be nested inside each other, and stomp never
crosses from a root into another filesystem mounted inside it.

## Grant directories

A **grant** claims one or more directories, and **everything under them**
counts toward it: files, subdirectories, software environments, caches.

```toml
[[grant]]
id   = "NSF-2231"
end  = 2027-08-31
dirs = ["~/soil_carbon", "~/soil_carbon_runs"]
```

This matches how research data is usually organized, one directory tree per
project, and it makes attribution exact. On CephFS the filesystem keeps
running totals for every directory, so a grant's usage is just the sum of its
directories' totals, available instantly.

### Shared directories

Sometimes two grants really do pay for one project. List the directory in
each grant, and stomp divides it between them, evenly unless you say
otherwise:

```toml
[[grant]]
id   = "NSF-2231"
dirs = ["~/soil_carbon", "~/carbon_mapping@0.25"]

[[grant]]
id   = "USDA-1180"
dirs = ["~/carbon_mapping"]
```

`@0.25` (or `@25%`) after a path is the grant's **share** of that directory.
Here `NSF-2231` takes 25% of `~/carbon_mapping` and `USDA-1180`, which gives
no share, takes what's left: 75%. The rules:

- Shares that are written are kept. Grants that list the directory without
  one split what's left evenly; with no shares written at all, that's an even
  split.
- Shares can't add up to more than 100%. If they add up to less and every
  grant gave one, the rest is **unassigned**. So `"~/carbon_mapping@0.25"` in
  a single grant claims a quarter of it and leaves the rest unassigned.
- Everything under the directory is divided the same way: its size and file
  count, its history and TB-months, its scan profiles, and the CPU and GPU
  hours of jobs that ran in it.

`stomp usage` lists the shared directories below its table, `stomp du` and
`stomp tui` show the shares beside them, and `stomp report grant` counts the
grant's share of each one.

Shares belong to the directory as a whole. A grant can't take a share of a
directory inside another grant's: one grant's directory still can't be
inside another's, and stomp refuses a config that does that:

```text
~/soil_carbon/marsh_subset (grant USDA-1180) is inside ~/soil_carbon (grant NSF-2231); grant directories must not overlap
```

Either list `~/soil_carbon` itself in both grants and share it, or give each
grant its own subdirectory.

Listing the same directory twice in one grant, or a directory inside another
of the same grant's, is harmless: stomp warns and counts it once. If the two
entries give different shares, it's an error, since stomp can't tell which
you meant.

A directory whose name ends in `@` and a number, like `runs@2024`, would be
read as a share. Write it as a table instead:
`dirs = [{ path = "~/runs@2024" }]`, with `share = 0.25` inside the braces if
it needs one.

### Directories must be inside a root

stomp resolves every path to its real location, following symlinks. If
`~/project` is a symlink to `/project/rivera/alex`, then `/project/rivera/alex`
has to be inside a root, so add it to `roots`.

## Unassigned

Whatever is under a root but outside every grant directory is
**unassigned**: your dotfiles, software in `~/miniconda3`, scratch work,
papers. Unassigned is often large, and seeing it is useful in itself.
`stomp du` shows which top-level directories make it up.

When you have several roots, `stomp usage` shows unassigned space per root.

## Excluded directories

Some directories are counted but treated specially:

| Kind | Examples |
|------|----------|
| environment | Apptainer/Singularity sandboxes, conda environments, Python venvs |
| cache | `~/.cache`, `~/.apptainer/cache`, `~/.singularity/cache`, `~/.conda/pkgs`, and `pkgs` inside `~/miniconda3`, `~/anaconda3`, `~/miniforge3` and `~/mambaforge` |
| excluded | anything matching `scan.exclude` |
| stomp data | stomp's own data and staging directories |

They count toward whichever grant (or unassigned) they're under, at full size,
but detailed scans don't walk inside them, and they're never archived. A
venv or sandbox holds thousands of files that can be rebuilt in minutes;
archiving them file by file isn't worth it. `stomp report reclaimable` lists
them with suggestions for slimming them down.

## Changing your mind

Grant attribution is computed from the **current** config every time. Usage
history, scans and job records are stored by path, not by grant. So if you
move `~/soil_carbon_runs` from one grant to another, its whole history moves
with it, and so do jobs attributed by working directory. Changing a shared
directory's shares re-divides its history the same way. Jobs you tagged
explicitly with `stomp jobs log` or `stomp jobs retag` keep their grant.

You can change the mapping by editing the config, or by pressing `g` in
[`stomp tui`](@/tutorials/browse.md), which edits the file for you. Adding a
directory to a second grant there shares it between them.

## Grant IDs

A grant's `id` is what you type in commands and see in reports. Use the
funder's number or any short name: letters, digits, `-`, `_` and `.`, up to 64
characters. Two IDs are reserved: `unassigned`, and `stomp`, which compute
reports use for stomp's own overhead, such as scans.

A grant doesn't need directories. One with only an `id` (and maybe dates) can
still collect compute jobs logged to it.
