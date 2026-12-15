# Cloud op copies (azolo-pms, azolo-pur, azolo-bo)

RT-2055 task P3. Each cloud keeps a generated copy of this repo's op registry for its profile (`smile-pms`,
`azolo-pur`, `azolo-bo`): `registry-copy/ops-registry.gen.ts`, `ops-manifest.json` (`generate.mjs`
`manifestOf` cut to the profile) and `ops-manifest.source.json` (this repo's commit + sha256 pins). After a
registry change merges to `main`, refresh them from a checkout with the cloud repos next to it:

```sh
git fetch origin
go run -C tools/dlops . ops-registry sync-clouds            # writes the copies in ../azolo-pms ../azolo-pur ../azolo-bo
go run -C tools/dlops . ops-registry sync-clouds --check    # read-only: fails when a cloud copy differs from origin/main
```

Then one PR per cloud (its `packages/shared` tests check the pin offline). Each cloud's own
`docs/ops/ops-manifest-copy.md` says when a deploy is needed.
