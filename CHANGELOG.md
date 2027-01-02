# Changelog

## [0.1.2](https://github.com/modenicheng/moiren/compare/v0.1.1...v0.1.2) (2027-01-02)


### Features

* **media:** extract moiren-media from the engine ([#303](https://github.com/modenicheng/moiren/issues/303)) ([2a05e35](https://github.com/modenicheng/moiren/commit/2a05e35e48a8896a25e96cb79fa20bb6202479fa))
* **recorder:** extract moiren-recorder from the engine ([#302](https://github.com/modenicheng/moiren/issues/302)) ([9fc070a](https://github.com/modenicheng/moiren/commit/9fc070aaea8167d88352c22068d98c9347197370))
* **threads:** extract moiren-threads from the engine ([#306](https://github.com/modenicheng/moiren/issues/306)) ([d7c42cd](https://github.com/modenicheng/moiren/commit/d7c42cd3b2e972022cecc8fb54dbdfd131ae9593))
* **ui-kit:** complete state/chip semantic tokens, builder aliases, and pure-visual primitives ([#322](https://github.com/modenicheng/moiren/issues/322)) ([d0d577d](https://github.com/modenicheng/moiren/commit/d0d577dee83a07088495e9638f33e6e7ba10fcc7))
* **ui-kit:** smooth wheel scrolling for every scroll container ([#346](https://github.com/modenicheng/moiren/issues/346)) ([e048b39](https://github.com/modenicheng/moiren/commit/e048b39fe1aa47fa2552504435f275e05f9eb3a8))
* **ui:** add port selection, live matrix/mixer drag-reorder, and page deselection ([a9b7dbe](https://github.com/modenicheng/moiren/commit/a9b7dbea40232bd929abaaba426cadca22e09c29))
* **ui:** add workstation shortcuts and fix stale focus across page switches ([#315](https://github.com/modenicheng/moiren/issues/315)) ([14e410d](https://github.com/modenicheng/moiren/commit/14e410ddbfeed0eef735e299b1c0f683a4750e9f))
* **ui:** complete sidechain S3c-3 inspector controls, audition badges, and bus summary ([#316](https://github.com/modenicheng/moiren/issues/316)) ([b105044](https://github.com/modenicheng/moiren/commit/b1050447da988075ff7d6ed5117f4b078be5cdbd))
* **ui:** EQ vertical gain scale, inspector spectrum probe, and Matrix/sidebar selection fixes ([#312](https://github.com/modenicheng/moiren/issues/312)) ([8862101](https://github.com/modenicheng/moiren/commit/886210152d2d33a825243df9866f9059ae378e86))
* **ui:** polish EQ/dynamics plot interactions, rotary fine-tuning, and WYSIWYG drag previews ([d62c272](https://github.com/modenicheng/moiren/commit/d62c272a42d46d9cb31bac10db82da13e2262c82))


### Bug Fixes

* **app:** close out VST2 preset restore, send tap, batch undo, entry refusal, and autosave safety ([#317](https://github.com/modenicheng/moiren/issues/317)) ([51b8c4f](https://github.com/modenicheng/moiren/commit/51b8c4f980dbc12b14f64b3651bbedb0f5925117))
* **app:** unblock the Windows installer and close the clippy blind spot ([#311](https://github.com/modenicheng/moiren/issues/311)) ([606dd2a](https://github.com/modenicheng/moiren/commit/606dd2a8e88bada7dc5f889664ee82ad87f815b4))
* **audio:** close P1 media/recorder races and plugin staging aliasing ([#330](https://github.com/modenicheng/moiren/issues/330)) ([5c3e318](https://github.com/modenicheng/moiren/commit/5c3e318d81c8329d729454f7b21c5d3bf9413fc4))
* close audit P0s (VST3 ISizeableStream vtable & fader ruler overlap) ([#329](https://github.com/modenicheng/moiren/issues/329)) ([1bd0d6b](https://github.com/modenicheng/moiren/commit/1bd0d6b07072f7915432c33a0b352ac38d96636d))
* **plugins:** close P1 plugin-host cancellation/timer races and VST3 unwind/FFI bugs ([#331](https://github.com/modenicheng/moiren/issues/331)) ([c0a6fec](https://github.com/modenicheng/moiren/commit/c0a6fecb6c8b931ce47c38e4e98fe0706e18b7a3))
* **service,audio:** start graphs with unbound IO and simplify default graph ([#343](https://github.com/modenicheng/moiren/issues/343)) ([fd8482c](https://github.com/modenicheng/moiren/commit/fd8482c61ea6432ae605ed85dc8262c44183d3ab))
* **service,plugins:** 修复 P2 生命周期、回调清理、COM 释放及热路径重复校验 ([#337](https://github.com/modenicheng/moiren/issues/337)) ([7404000](https://github.com/modenicheng/moiren/commit/7404000647cba05b1478927b086dd1b1f7a946c6))
* **service,ui:** address [#343](https://github.com/modenicheng/moiren/issues/343)–[#345](https://github.com/modenicheng/moiren/issues/345) review findings ([#347](https://github.com/modenicheng/moiren/issues/347)) ([00399fe](https://github.com/modenicheng/moiren/commit/00399fe9d44b069597955de40380bd032785eaf1))
* **service:** close P1 preset save/undo, checkpoint, document reset, and recording bugs ([#332](https://github.com/modenicheng/moiren/issues/332)) ([b344a9e](https://github.com/modenicheng/moiren/commit/b344a9e11ea2729ea27c011a2d3a81b46c5dde6b))
* **ui-kit:** 修复强调色对比度、焦点环与 Inter 400/700 字重 ([#333](https://github.com/modenicheng/moiren/issues/333)) ([4950195](https://github.com/modenicheng/moiren/commit/4950195d2edcafcecc3a5e68269852be585e0a44))
* **ui:** fix plugin library scroll viewport, collapse filters, drop dots, and move footer actions to menu ([#345](https://github.com/modenicheng/moiren/issues/345)) ([4a76952](https://github.com/modenicheng/moiren/commit/4a76952d6dd1ad5c4b20ec81fc45a7a03791010b))
* **ui:** P2 体验细节收口与仓库卫生整理 ([#335](https://github.com/modenicheng/moiren/issues/335)) ([57bdd30](https://github.com/modenicheng/moiren/commit/57bdd30fa170d53e70f5c48796324076f0f24b3a))
* **ui:** restore Windows virtual_inputs test imports and apply rustfmt ([c25ba3e](https://github.com/modenicheng/moiren/commit/c25ba3e03621330fe386ee72aaee9a92a1f252f0))
* **ui:** 修复 EQ 滚轮、浮层与焦点陷阱、侧栏滚动条、窄窗布局及文档漂移 ([#334](https://github.com/modenicheng/moiren/issues/334)) ([1e63293](https://github.com/modenicheng/moiren/commit/1e632936a62bc3b21c8522d4ed17804e33d4bc9a))


### Performance Improvements

* **engine,audio:** 修复 P2 DSP 安全、Supervisor 1 ms 热路径及媒体/录音竞态 ([#336](https://github.com/modenicheng/moiren/issues/336)) ([df79ac8](https://github.com/modenicheng/moiren/commit/df79ac8030dafe4a4ca1532e534090fd06f71292))

## [0.1.1](https://github.com/modenicheng/moiren/compare/v0.1.0...v0.1.1) (2026-12-14)


### Features

* **app:** edit and persist the sidechain parameters of the dynamics nodes ([#265](https://github.com/modenicheng/moiren/issues/265)) ([a13e476](https://github.com/modenicheng/moiren/commit/a13e47682d0ec1ac6d0f61f5e5eca1ca66c659be))
* **app:** keep plugin node ports in step with their plugin's descriptor ([#264](https://github.com/modenicheng/moiren/issues/264)) ([3501b2e](https://github.com/modenicheng/moiren/commit/3501b2e27db901c2fa33ba1146c2dacfd20b98b0))
* **audio:** add fixed-depth ducker and downward expander nodes ([#296](https://github.com/modenicheng/moiren/issues/296)) ([96feca2](https://github.com/modenicheng/moiren/commit/96feca227e5d2243708c1b3a899ff87d2291e99a))
* **audio:** isolate device failures and support numeric buffer requests ([#239](https://github.com/modenicheng/moiren/issues/239)) ([8497829](https://github.com/modenicheng/moiren/commit/8497829328cbb4f2afe366dfff84364a5be445ed))
* **audio:** mix applications through Moiren virtual playback devices ([#229](https://github.com/modenicheng/moiren/issues/229)) ([c1ee14f](https://github.com/modenicheng/moiren/commit/c1ee14f8e1c2d4bbdfa7c145ee9dac61a340aa3a))
* **audio:** mix one ASIO driver with WASAPI endpoints ([#241](https://github.com/modenicheng/moiren/issues/241)) ([e6ba370](https://github.com/modenicheng/moiren/commit/e6ba370e38fff80a78f5f8c62a2bc81849fb6114))
* **audio:** route monitored application output to a silent sink ([#225](https://github.com/modenicheng/moiren/issues/225)) ([ee8e1ff](https://github.com/modenicheng/moiren/commit/ee8e1ffd0e70a8db41335db3013c1f43e04238b8))
* **audio:** show USB/IP transport counters in the device timing panel ([#235](https://github.com/modenicheng/moiren/issues/235)) ([d4c410d](https://github.com/modenicheng/moiren/commit/d4c410d542bfb5ad1031d9b667367b0bb670fc37))
* **core:** declared port layouts and sidechain port semantics (S1) ([#251](https://github.com/modenicheng/moiren/issues/251)) ([8b337ac](https://github.com/modenicheng/moiren/commit/8b337ac935a6cb6135de5f2f0009997aec8df5fd))
* **engine:** lower sidechain inputs and allow sidechain IO reuse (S2) ([#254](https://github.com/modenicheng/moiren/issues/254)) ([df893c5](https://github.com/modenicheng/moiren/commit/df893c552f5c29a60ad7599fc35db5e027fb9537))
* **engine:** route graph sidechains into plugin aux inputs (S4b) ([#261](https://github.com/modenicheng/moiren/issues/261)) ([401bd05](https://github.com/modenicheng/moiren/commit/401bd05f3daf7f91605f4d0c0e51ad6dec4522db))
* **engine:** sidechain detection for the builtin dynamics processors (S3a) ([#256](https://github.com/modenicheng/moiren/issues/256)) ([4f0e63d](https://github.com/modenicheng/moiren/commit/4f0e63d9bf997a2fed4c4cdb687e577eccfb6d40))
* **graph:** mix and move applications on virtual inputs ([#243](https://github.com/modenicheng/moiren/issues/243)) ([e2e6d0e](https://github.com/modenicheng/moiren/commit/e2e6d0e07dc022e25c33821f0fdbc4038cbf3245))
* **graph:** rebuild EQ, recorder, dynamics and routing nodes ([#228](https://github.com/modenicheng/moiren/issues/228)) ([85db9c9](https://github.com/modenicheng/moiren/commit/85db9c96313c2d78b484f96bfb02bec6f9d271b8))
* **media:** add the media playlist node ([#253](https://github.com/modenicheng/moiren/issues/253)) ([3ee39f1](https://github.com/modenicheng/moiren/commit/3ee39f148a62abb499c3e672db1064f2a582b332))
* **plugins:** host multi-bus plugins with sidechain inputs (S4a) ([#257](https://github.com/modenicheng/moiren/issues/257)) ([99c85dc](https://github.com/modenicheng/moiren/commit/99c85dc7a2a6841b2dd78d841906672d6bb768f8))
* **plugins:** host split plugin editors and browse plugins by category ([#248](https://github.com/modenicheng/moiren/issues/248)) ([85663db](https://github.com/modenicheng/moiren/commit/85663db9b6039313d777745b8d377cbe6a476b8c))
* **plugins:** probe plugin buses from the example and record the S0 results (S0) ([#252](https://github.com/modenicheng/moiren/issues/252)) ([1a9280d](https://github.com/modenicheng/moiren/commit/1a9280d05cb39d6a6ca539790b57812dd777bdf0))
* **plugins:** redesign VST3/CLAP plugin import, scanning, and selection UX ([#244](https://github.com/modenicheng/moiren/issues/244)) ([ae43d3a](https://github.com/modenicheng/moiren/commit/ae43d3a82b901e8702366a471ef7dec9aa099d88))
* **ui:** add accordion sections to the inspector ([#226](https://github.com/modenicheng/moiren/issues/226)) ([eb6ce28](https://github.com/modenicheng/moiren/commit/eb6ce28e55c659ea3e44e1dc5577830ed9a6741a))
* **ui:** mute applications from the row icon and show the lifted row while dragging ([#259](https://github.com/modenicheng/moiren/issues/259)) ([e7a222c](https://github.com/modenicheng/moiren/commit/e7a222c41885dcaa58eb5b44b46756b34bbf51ed))
* **ui:** present the sidechain input ports (S3c-2) ([#271](https://github.com/modenicheng/moiren/issues/271)) ([71229de](https://github.com/modenicheng/moiren/commit/71229dea09f56833b349a7f129899d63e9d0745a))
* **ui:** redesign the shared sidebar as a channel console ([#223](https://github.com/modenicheng/moiren/issues/223)) ([a6c20e9](https://github.com/modenicheng/moiren/commit/a6c20e9dc8567d853312042dab89a971622c8af2))
* **ui:** refine the tray mixer flyout ([#242](https://github.com/modenicheng/moiren/issues/242)) ([e739ecc](https://github.com/modenicheng/moiren/commit/e739eccbf9532bd5e51176816373272eda857ec5))
* **ui:** unify live spectra, dynamics feedback and workstation controls ([#295](https://github.com/modenicheng/moiren/issues/295)) ([9d3e93b](https://github.com/modenicheng/moiren/commit/9d3e93b591f040e3750f3abeef575ce51d82571d))
* **ui:** unify node and application meter displays on one ballistics layer ([#249](https://github.com/modenicheng/moiren/issues/249)) ([05f6d6c](https://github.com/modenicheng/moiren/commit/05f6d6cda1da8a5d22676753fc659d79cebfd268))
* **ui:** unify strip wheel handling, stereo steps, and clip reset ([#238](https://github.com/modenicheng/moiren/issues/238)) ([33129e2](https://github.com/modenicheng/moiren/commit/33129e22587040afef032eaaeb43a9529329aee6))
* **vad:** use USB/IP for Windows virtual audio devices ([#232](https://github.com/modenicheng/moiren/issues/232)) ([7ddc04f](https://github.com/modenicheng/moiren/commit/7ddc04f78864793d4252e030425643f54428a1ac))


### Bug Fixes

* address the post-merge independent review findings ([#275](https://github.com/modenicheng/moiren/issues/275)) ([15e64e5](https://github.com/modenicheng/moiren/commit/15e64e57336046afca37aa03bd8c37d09130f6a0))
* **app:** center Devices and discover audio resources automatically ([#224](https://github.com/modenicheng/moiren/issues/224)) ([2fa87a2](https://github.com/modenicheng/moiren/commit/2fa87a2e93fe44eeb79f06e81054c04148ea83c9))
* **app:** rename virtual devices in place ([#247](https://github.com/modenicheng/moiren/issues/247)) ([819a589](https://github.com/modenicheng/moiren/commit/819a58970d12426fd1e0d6630e7b82b15af39a35))
* **app:** reuse canvas glyphs during graph zoom ([#236](https://github.com/modenicheng/moiren/issues/236)) ([cc316f4](https://github.com/modenicheng/moiren/commit/cc316f4ed7c7a934c115de1ebfad3a126f34a687))
* **audio:** create virtual playback through USB/IP ([#230](https://github.com/modenicheng/moiren/issues/230)) ([22db099](https://github.com/modenicheng/moiren/commit/22db099e5e410ea65f314eb8a8323e681d6a1de5))
* **audio:** keep USB/IP playback when Windows selects it ([#231](https://github.com/modenicheng/moiren/issues/231)) ([9aa6a7d](https://github.com/modenicheng/moiren/commit/9aa6a7d5b4d482d8b68b85d8ce1b70c8cc0773b8))
* **audio:** make rejected device configurations recoverable ([#221](https://github.com/modenicheng/moiren/issues/221)) ([02e10e1](https://github.com/modenicheng/moiren/commit/02e10e19d69f98e9d306c08eb5695fde32ee5732))
* **audio:** restore app routes and survive endpoint loss ([#227](https://github.com/modenicheng/moiren/issues/227)) ([30063e6](https://github.com/modenicheng/moiren/commit/30063e6e3b3fb9d8febb0eb35dc529f4b4798d1d))
* **audio:** schedule USB/IP transport threads with MMCSS ([#233](https://github.com/modenicheng/moiren/issues/233)) ([1f9b5e8](https://github.com/modenicheng/moiren/commit/1f9b5e8354b2d250fa0c567c3cb4b76a2f19615a))
* **graph:** refresh virtual input application meters independently ([#246](https://github.com/modenicheng/moiren/issues/246)) ([7177c08](https://github.com/modenicheng/moiren/commit/7177c0872ffaa138e9a5e5ba9649c934d5b26f26))
* **plugins:** scan recursively during desktop startup ([#245](https://github.com/modenicheng/moiren/issues/245)) ([7cf984d](https://github.com/modenicheng/moiren/commit/7cf984d5a65879850e6ec0d995b2f669bd570e1f))
* **ui:** keep graph scroll gestures on their initial target ([#294](https://github.com/modenicheng/moiren/issues/294)) ([b149560](https://github.com/modenicheng/moiren/commit/b149560ef626a7aaad50e0de8e83735f568faae8))
* **ui:** let card meters reset the clip latch and stop relighting it ([#240](https://github.com/modenicheng/moiren/issues/240)) ([9e54752](https://github.com/modenicheng/moiren/commit/9e547520c6d8e1f11539b71e6cc51d77a4440d90))
* **ui:** let touchpad pans turn without lifting on the graph ([#298](https://github.com/modenicheng/moiren/issues/298)) ([625365b](https://github.com/modenicheng/moiren/commit/625365bd1109f85bc67c4536334e59f7ad6d1502))
* **ui:** 让动态处理器工作点跟随真实检测电平，并完善频谱显示 ([#297](https://github.com/modenicheng/moiren/issues/297)) ([5bbfb06](https://github.com/modenicheng/moiren/commit/5bbfb06b8202afc6617ffe66eeac84a3f2eabac3))

## 0.1.0 (2026-12-05)


### Features

* **release:** automate Windows installer distribution ([#219](https://github.com/modenicheng/moiren/issues/219)) ([1c9ee2e](https://github.com/modenicheng/moiren/commit/1c9ee2e2c2b493fdc9165d1901af9103e3238ab4))
