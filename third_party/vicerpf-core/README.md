# vicerpf-core

The library under [vicerpf](https://github.com/0x000NULL/vicerpf). It opens, decrypts, decodes, names, verifies
and rebuilds the RPF9 archives of GTA VI (Xbox Series). It reads the keys and cipher tables from your
own `game_scarlett_master.exe` at run time. Nothing from the game is in this crate.

```rust
use vicerpf_core::{exe::Exe, rpf::Archive};
let exe = Exe::load("game_scarlett_master.exe".as_ref())?;
let a = Archive::open(&exe, "common.rpf".as_ref())?;
for e in &a.entries {
    let bytes = a.read(&exe, e)?;
}
```

The format is in [docs/FORMAT.md](https://github.com/0x000NULL/vicerpf/blob/main/docs/FORMAT.md). MIT.
