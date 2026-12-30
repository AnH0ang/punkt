# Changelog

## [0.2.0](https://github.com/AnH0ang/punkt/compare/v0.1.1...v0.2.0) (2026-12-30)


### ⚠ BREAKING CHANGES

* a local.yaml with the `profiles:` list no longer loads; `punkt profile use <NAME>` replaces the key. `--profile` on `status` and `diff` takes one name. Hooks receive `PUNKT_PROFILE` instead of `PUNKT_PROFILES`. A machine that used none of the declared profiles needs an empty one, such as `home: {}`.

### Features

* one profile per machine, and `clone` asks for it ([2e1207e](https://github.com/AnH0ang/punkt/commit/2e1207ef61f4fbd3c5c78814ca88a56ac67db32e))
