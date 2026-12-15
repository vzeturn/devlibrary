# dl-config

Layered configuration for tools and services: defaults, then a JSON file, then
environment variables (later layers win). Keys are flat dotted strings (`rt.url`).

```rust
use dl_config::Config;
let mut cfg = Config::new();
cfg.set_default("rt.timeout_secs", "25");
// cfg.load_file("/etc/app.json")?; cfg.load_env("APP_");   // APP_RT__URL -> rt.url
assert_eq!(cfg.get_u64("rt.timeout_secs").unwrap(), Some(25));
```

- File: a JSON object; nested objects flatten with `.`, arrays keep their JSON text, nulls are skipped.
- Env: `PREFIX_A__B_C` becomes `a.b_c` (`__` separates levels, the rest is lower-cased).
- `Config` never prints values in `Debug`; use `get` explicitly (tokens live here).
- A missing file is an error from `load_file`; use `load_file_optional` to skip it.

Replaces: Go `viper` / `envconfig`, Node `dotenv` + `config`, .NET `Microsoft.Extensions.Configuration`.
