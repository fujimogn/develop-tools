# sample-app TypeScript 診断 fixture

出典の固定 SHA は `974b8e0120cfb3c231d12e3617e203342b662a46`。root の `tsconfig.json` から厳格な型検査と `apps/web` の除外、ui-check から root の継承と対象範囲、web から増分設定・生成型の `rootDirs` と対象範囲を残した。依存ライブラリとアプリ実行に要る設定は省いた。

| 入口 | 出典と最小化 | 負例の期待値 |
| --- | --- | --- |
| root | `packages/domain/src/entities/addition-type.ts` の定数と、定数の型を使う小さな代入 | 同ファイルの3行目で TS2322 |
| ui-check | `packages/ui-check/store.ts` の `Item` 型と、小さな初期化 | 同ファイルの11行目で TS2322 |
| web | `apps/web/app/routes/child-detail.tsx` の生成された `Route.LoaderArgs` を参照する形。生成宣言は最小の stand-in | `apps/web/app/routes/child-detail.ts` の4行目で TS2322 |

正常例は両方の exit 0、負例は tsc=1・tsrs=2 と上表の診断を要求する。負例の変更はテストが一時ディレクトリのコピーに加える。web では増分キャッシュをコンパイラごとに分ける。この fixture の範囲は比較 CLI と三つの検査入口の設定で、sample-app 本体の依存生成や CI の検査範囲は対象 repo で確認する。

`packages/cli` から、Bun で用意した TypeScript 7.0.2 と tsrs 7.1.0-beta.tsrs6 の native binary を指定して実行する。

```sh
TSC_BIN=/absolute/path/to/tsc TSRS_BIN=/absolute/path/to/tsrs \
  cargo test --locked -p develop-tools-core --test compare-tsrs -- --ignored
```
