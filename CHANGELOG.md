# Changelog

## [0.4.97](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.96...studio-worker-v0.4.97) (2027-01-02)


### Bug Fixes

* an old hardware error is told once ([#471](https://github.com/webbertakken/studio-worker/issues/471)) ([3dea961](https://github.com/webbertakken/studio-worker/commit/3dea96185b95fbbdc3a7577aa4c19d5764065fa6))

## [0.4.96](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.95...studio-worker-v0.4.96) (2027-01-01)


### Bug Fixes

* a warm picture waits for no folder search ([#469](https://github.com/webbertakken/studio-worker/issues/469)) ([3e25004](https://github.com/webbertakken/studio-worker/commit/3e25004a2a2a3a1b00a41db01c49570383835eeb))

## [0.4.95](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.94...studio-worker-v0.4.95) (2027-01-01)


### Features

* tell the studio what this computer lends ([#467](https://github.com/webbertakken/studio-worker/issues/467)) ([6563d55](https://github.com/webbertakken/studio-worker/commit/6563d55599865eec42ad9ad78bbf465aeaf655ef))

## [0.4.94](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.93...studio-worker-v0.4.94) (2027-01-01)


### Bug Fixes

* a failed llama load is told once ([#464](https://github.com/webbertakken/studio-worker/issues/464)) ([8aa09d2](https://github.com/webbertakken/studio-worker/commit/8aa09d2ff3e2413bcfea4ee042980818311e32a1))

## [0.4.93](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.92...studio-worker-v0.4.93) (2027-01-01)


### Bug Fixes

* **deps:** mend a deadlock in the Linux tray ([#461](https://github.com/webbertakken/studio-worker/issues/461)) ([011f3b3](https://github.com/webbertakken/studio-worker/commit/011f3b31bab949cd24f0193c8c52ec2d5a243775))
* **ui:** the tray says Resume while paused ([#462](https://github.com/webbertakken/studio-worker/issues/462)) ([bf01f46](https://github.com/webbertakken/studio-worker/commit/bf01f46ca3436b87b9dbc0596c15140e94c4fcad))

## [0.4.92](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.91...studio-worker-v0.4.92) (2027-01-01)


### Features

* tell what breaks from the first start ([#459](https://github.com/webbertakken/studio-worker/issues/459)) ([d51562a](https://github.com/webbertakken/studio-worker/commit/d51562a1ad6324de01ccb527c09e2854935f7ef0))


### Bug Fixes

* a loaded model holds the memory it needs ([#457](https://github.com/webbertakken/studio-worker/issues/457)) ([82dc117](https://github.com/webbertakken/studio-worker/commit/82dc117ec9cb4ebc1a7348187aecc74c12434ba6))
* keep test words out of the error vocabulary ([#460](https://github.com/webbertakken/studio-worker/issues/460)) ([799e6ee](https://github.com/webbertakken/studio-worker/commit/799e6ee7329aa389fa479b8ab5751c9e5553e665))
* tell a failed load, not llama.cpp's lines ([#456](https://github.com/webbertakken/studio-worker/issues/456)) ([175dc7f](https://github.com/webbertakken/studio-worker/commit/175dc7fb142cfc1767343d6ef774d3c2a37e75f0))

## [0.4.91](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.90...studio-worker-v0.4.91) (2026-12-31)


### Bug Fixes

* a card is offered no job it cannot hold ([#452](https://github.com/webbertakken/studio-worker/issues/452)) ([f338a15](https://github.com/webbertakken/studio-worker/commit/f338a15b1229ad2ad88b9bc2ddf41288bb47b1cd))

## [0.4.90](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.89...studio-worker-v0.4.90) (2026-12-31)


### Bug Fixes

* let the build read the error vocabulary ([#449](https://github.com/webbertakken/studio-worker/issues/449)) ([e26bec3](https://github.com/webbertakken/studio-worker/commit/e26bec3e7874d687203493a8a4ea1773a1a4bb62))

## [0.4.89](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.88...studio-worker-v0.4.89) (2026-12-31)


### Bug Fixes

* a failed music start says its real cause ([#447](https://github.com/webbertakken/studio-worker/issues/447)) ([e31c07b](https://github.com/webbertakken/studio-worker/commit/e31c07b7b5fa79e7c2854242c2432367de8132fe))

## [0.4.88](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.87...studio-worker-v0.4.88) (2026-12-31)


### Features

* tell Reflex what breaks, once allowed ([#445](https://github.com/webbertakken/studio-worker/issues/445)) ([0f36783](https://github.com/webbertakken/studio-worker/commit/0f36783471e7336c97e7c0dd6b2437eb0ff36093))


### Bug Fixes

* a studio job keeps its gpu slot to the end ([#446](https://github.com/webbertakken/studio-worker/issues/446)) ([320f6a9](https://github.com/webbertakken/studio-worker/commit/320f6a97c7201dcb8f731c83c60c597ac32ac7fc))

## [0.4.87](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.86...studio-worker-v0.4.87) (2026-12-30)


### Bug Fixes

* **deps:** mend tiny_http and zbus advisories ([#440](https://github.com/webbertakken/studio-worker/issues/440)) ([3b8a7f4](https://github.com/webbertakken/studio-worker/commit/3b8a7f40f44e683e649c84b0f62a70eff312d157))
* security fixes skip the crate age ([#442](https://github.com/webbertakken/studio-worker/issues/442)) ([20a1c9e](https://github.com/webbertakken/studio-worker/commit/20a1c9eb7bd2ddac4b038bb3ae0a013fad4bf463))

## [0.4.86](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.85...studio-worker-v0.4.86) (2026-12-30)


### Features

* lend through the studio ([#438](https://github.com/webbertakken/studio-worker/issues/438)) ([3a50144](https://github.com/webbertakken/studio-worker/commit/3a50144ed0d8714e0eeca5d9299328b210bd5658))


### Bug Fixes

* start without a terminal or a window ([#436](https://github.com/webbertakken/studio-worker/issues/436)) ([224abfa](https://github.com/webbertakken/studio-worker/commit/224abfad9f1f448975c75c914290d813afb2f6a5))

## [0.4.85](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.84...studio-worker-v0.4.85) (2026-12-30)


### Features

* tell how the processor may rest ([#435](https://github.com/webbertakken/studio-worker/issues/435)) ([bc7af83](https://github.com/webbertakken/studio-worker/commit/bc7af8337aad6b678ec6ffdddfc3c3aa8d548a4b))

## [0.4.84](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.83...studio-worker-v0.4.84) (2026-12-30)


### Bug Fixes

* a hung GPU no longer holds a worker ([#433](https://github.com/webbertakken/studio-worker/issues/433)) ([adab3a1](https://github.com/webbertakken/studio-worker/commit/adab3a1191ca7524a4f0c707c251e599346990f7))

## [0.4.83](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.82...studio-worker-v0.4.83) (2026-12-30)


### Features

* a judge hears sounds and songs ([#431](https://github.com/webbertakken/studio-worker/issues/431)) ([be9932c](https://github.com/webbertakken/studio-worker/commit/be9932c547ecefacfc0264fd3b44b186a031f986))

## [0.4.82](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.81...studio-worker-v0.4.82) (2026-12-30)


### Features

* a hardware error says which way it came ([#429](https://github.com/webbertakken/studio-worker/issues/429)) ([b17e6eb](https://github.com/webbertakken/studio-worker/commit/b17e6eb9e92f3ecba12f520c0cab368ab64fe93b))

## [0.4.81](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.80...studio-worker-v0.4.81) (2026-12-30)


### Features

* a warm server makes pictures from pictures ([#427](https://github.com/webbertakken/studio-worker/issues/427)) ([53fa7a1](https://github.com/webbertakken/studio-worker/commit/53fa7a150c3fbd5a92a69c780aed0ed6d66a9c12))

## [0.4.80](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.79...studio-worker-v0.4.80) (2026-12-30)


### Features

* a lender tells if its screens were off ([#424](https://github.com/webbertakken/studio-worker/issues/424)) ([1b630bb](https://github.com/webbertakken/studio-worker/commit/1b630bb541caaf0cd60fe5e10dea4e0070c528fe))


### Bug Fixes

* a hardware error's record arrives whole ([#421](https://github.com/webbertakken/studio-worker/issues/421)) ([f5bd325](https://github.com/webbertakken/studio-worker/commit/f5bd3256643618c75438bcc4fe61917ae8144f0b))
* **deps:** drop memoffset 0.5.6 with the GTK stack ([#422](https://github.com/webbertakken/studio-worker/issues/422)) ([abbe971](https://github.com/webbertakken/studio-worker/commit/abbe9717484144a39cc70f687d8c3b64f9256d17))

## [0.4.79](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.78...studio-worker-v0.4.79) (2026-12-29)


### Bug Fixes

* a job after a song starts 10 seconds sooner ([#411](https://github.com/webbertakken/studio-worker/issues/411)) ([a22aa9a](https://github.com/webbertakken/studio-worker/commit/a22aa9acdf4436e478b1627ddbddf6787fbbaa90))
* **ui:** move the Linux tray to ksni 0.4, zbus 6 ([#406](https://github.com/webbertakken/studio-worker/issues/406)) ([4bb514a](https://github.com/webbertakken/studio-worker/commit/4bb514aa111a604b03d23fa3404602d565c46b41))

## [0.4.78](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.77...studio-worker-v0.4.78) (2026-12-29)


### Features

* lent test runs show on the Jobs page ([#417](https://github.com/webbertakken/studio-worker/issues/417)) ([33c30e7](https://github.com/webbertakken/studio-worker/commit/33c30e755b98b2a8bd92cd3f3bafca3ca5994d18))

## [0.4.77](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.76...studio-worker-v0.4.77) (2026-12-29)


### Features

* a lender's last readings outlive a hang ([#414](https://github.com/webbertakken/studio-worker/issues/414)) ([8c59019](https://github.com/webbertakken/studio-worker/commit/8c590193f0dfd53c1130e2c6aec5f3d28db03716))


### Bug Fixes

* a 12 GB card may be lent as 12 GB ([#402](https://github.com/webbertakken/studio-worker/issues/402)) ([0bd61f9](https://github.com/webbertakken/studio-worker/commit/0bd61f910dc306d8440c0f8f93f37c364a558748))
* a later song skips the 15 s weights check ([#413](https://github.com/webbertakken/studio-worker/issues/413)) ([4a3748b](https://github.com/webbertakken/studio-worker/commit/4a3748b29cdc336be60030ce36ab85ce7444fb25))
* a worker says when its GPU is held ([#410](https://github.com/webbertakken/studio-worker/issues/410)) ([4220baf](https://github.com/webbertakken/studio-worker/commit/4220bafe4561788f90f7b7a51465b3e715b58a5c))

## [0.4.76](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.75...studio-worker-v0.4.76) (2026-12-26)


### Bug Fixes

* **stt:** the flush adds only the silence unheard ([#399](https://github.com/webbertakken/studio-worker/issues/399)) ([3163e62](https://github.com/webbertakken/studio-worker/commit/3163e62d2b2ec3c9841f4b26161f31a2616e1bf4))

## [0.4.75](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.74...studio-worker-v0.4.75) (2026-12-26)


### Features

* a lender tells what came before a hang ([#397](https://github.com/webbertakken/studio-worker/issues/397)) ([5147977](https://github.com/webbertakken/studio-worker/commit/5147977e6b428b784a2ca41d5d2c9eb554237c8b))

## [0.4.74](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.73...studio-worker-v0.4.74) (2026-12-26)


### Features

* **ui:** meters for CPU, RAM, GPU, VRAM and disk ([#395](https://github.com/webbertakken/studio-worker/issues/395)) ([81e51fa](https://github.com/webbertakken/studio-worker/commit/81e51fac0d5d05195e005b33b59b1bffdd873171))

## [0.4.73](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.72...studio-worker-v0.4.73) (2026-12-26)


### Features

* a lender tells of a hang ([#393](https://github.com/webbertakken/studio-worker/issues/393)) ([1669751](https://github.com/webbertakken/studio-worker/commit/1669751fe331562e77e4b7e999d9d1e389ac7f6f))

## [0.4.72](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.71...studio-worker-v0.4.72) (2026-12-25)


### Bug Fixes

* a sandbox gets the worker's health alone ([#391](https://github.com/webbertakken/studio-worker/issues/391)) ([cdd279d](https://github.com/webbertakken/studio-worker/commit/cdd279d66e1659a59876bcca20c58244906363d6))

## [0.4.71](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.70...studio-worker-v0.4.71) (2026-12-25)


### Bug Fixes

* a release survives a workflow change on main ([#389](https://github.com/webbertakken/studio-worker/issues/389)) ([06d2768](https://github.com/webbertakken/studio-worker/commit/06d2768ab1577c613883c6f0566ca5ec9d783b8b))

## [0.4.70](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.69...studio-worker-v0.4.70) (2026-12-25)


### Features

* an update proves where it was built ([#387](https://github.com/webbertakken/studio-worker/issues/387)) ([017e479](https://github.com/webbertakken/studio-worker/commit/017e4799d8df6816abf8bdba90d97137b987393e))

## [0.4.69](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.68...studio-worker-v0.4.69) (2026-12-25)


### Features

* a waiting worker shows the code to compare ([#385](https://github.com/webbertakken/studio-worker/issues/385)) ([ecfbf24](https://github.com/webbertakken/studio-worker/commit/ecfbf24b25a4eca630cc2b3d191b837da3f5517b))


### Bug Fixes

* a task's sizes have a most ([#384](https://github.com/webbertakken/studio-worker/issues/384)) ([c52d07f](https://github.com/webbertakken/studio-worker/commit/c52d07f8d71e75038353f12475232a6d44bd7f7d))

## [0.4.68](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.67...studio-worker-v0.4.68) (2026-12-25)


### Bug Fixes

* a slot log line is written in one piece ([#379](https://github.com/webbertakken/studio-worker/issues/379)) ([1bbd42f](https://github.com/webbertakken/studio-worker/commit/1bbd42fd14ed3c3de30af63ecd79acd8f249b46e))

## [0.4.67](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.66...studio-worker-v0.4.67) (2026-12-25)


### Features

* every worker keeps itself up to date ([#381](https://github.com/webbertakken/studio-worker/issues/381)) ([6847921](https://github.com/webbertakken/studio-worker/commit/6847921b26a250fcbbcfbcce98133d49a5390ea8))

## [0.4.66](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.65...studio-worker-v0.4.66) (2026-12-25)


### Features

* stay awake while lending ([#377](https://github.com/webbertakken/studio-worker/issues/377)) ([65587fb](https://github.com/webbertakken/studio-worker/commit/65587fb14e9d4d360adffc88dc49a179d6c8d5d3))

## [0.4.65](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.64...studio-worker-v0.4.65) (2026-12-25)


### Bug Fixes

* a varied sound is told whole seconds ([#376](https://github.com/webbertakken/studio-worker/issues/376)) ([e9affe8](https://github.com/webbertakken/studio-worker/commit/e9affe8f470d132d41e67ed09979bd994c43b06d))

## [0.4.64](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.63...studio-worker-v0.4.64) (2026-12-25)


### Features

* a sound varied from a start sound ([#374](https://github.com/webbertakken/studio-worker/issues/374)) ([47272d2](https://github.com/webbertakken/studio-worker/commit/47272d2372f6ade651110e39e4e4c3c84b25389d))

## [0.4.63](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.62...studio-worker-v0.4.63) (2026-12-25)


### Bug Fixes

* a song is waited for until its first event ([#372](https://github.com/webbertakken/studio-worker/issues/372)) ([acbe677](https://github.com/webbertakken/studio-worker/commit/acbe6779b0a8f00b711f811f09e125a53bf4ad01))

## [0.4.62](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.61...studio-worker-v0.4.62) (2026-12-25)


### Features

* lending renews itself, and paste works ([#370](https://github.com/webbertakken/studio-worker/issues/370)) ([826d730](https://github.com/webbertakken/studio-worker/commit/826d73050988c8cad42fc8dcba2fc5e095fc6d6d))

## [0.4.61](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.60...studio-worker-v0.4.61) (2026-12-25)


### Features

* **ui:** the Arms up icon ([#367](https://github.com/webbertakken/studio-worker/issues/367)) ([84e98cc](https://github.com/webbertakken/studio-worker/commit/84e98cc866e6337c64a2d9996af8e8b2907b8efd))

## [0.4.60](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.59...studio-worker-v0.4.60) (2026-12-25)


### Bug Fixes

* a song the service lost is tried again ([#364](https://github.com/webbertakken/studio-worker/issues/364)) ([3ff3cf1](https://github.com/webbertakken/studio-worker/commit/3ff3cf16b186f87c319afbc2fb8f006b1e04de84))

## [0.4.59](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.58...studio-worker-v0.4.59) (2026-12-25)


### Bug Fixes

* a failed job names its whole cause ([#360](https://github.com/webbertakken/studio-worker/issues/360)) ([319c740](https://github.com/webbertakken/studio-worker/commit/319c740ac46d1c39f87474df82ac1d6544c4a00b))

## [0.4.58](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.57...studio-worker-v0.4.58) (2026-12-25)


### Features

* lend this computer to a Spinner ([#358](https://github.com/webbertakken/studio-worker/issues/358)) ([8245b52](https://github.com/webbertakken/studio-worker/commit/8245b5233532db83684c32014f69e645fd7cbdd4))

## [0.4.57](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.56...studio-worker-v0.4.57) (2026-12-25)


### Features

* a home page for what a machine gives ([#356](https://github.com/webbertakken/studio-worker/issues/356)) ([0dfc15e](https://github.com/webbertakken/studio-worker/commit/0dfc15ea248bd4faba655103289f4bdc6d44384e))

## [0.4.56](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.55...studio-worker-v0.4.56) (2026-12-24)


### Features

* job inputs have their own address rules ([#354](https://github.com/webbertakken/studio-worker/issues/354)) ([bcd760e](https://github.com/webbertakken/studio-worker/commit/bcd760e046082c228bc06bcd78c866cce189fe41))

## [0.4.55](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.54...studio-worker-v0.4.55) (2026-12-22)


### Bug Fixes

* keep a running job across a reconnect ([#350](https://github.com/webbertakken/studio-worker/issues/350)) ([d6a1301](https://github.com/webbertakken/studio-worker/commit/d6a13017c4146724d0bf71f81f8aab0a85b9d1d3))

## [0.4.54](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.53...studio-worker-v0.4.54) (2026-12-22)


### Features

* refine TRELLIS.2 meshes with UltraShape ([#347](https://github.com/webbertakken/studio-worker/issues/347)) ([fcd4ac3](https://github.com/webbertakken/studio-worker/commit/fcd4ac34c8584da6d1ba815c69e3525b54e1d15c))

## [0.4.53](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.52...studio-worker-v0.4.53) (2026-12-19)


### Features

* hold Spinner's gpu slot for every job ([#343](https://github.com/webbertakken/studio-worker/issues/343)) ([9997661](https://github.com/webbertakken/studio-worker/commit/9997661da6c668edd03e0f608cae152c2aa5c73b))

## [0.4.52](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.51...studio-worker-v0.4.52) (2026-12-16)


### Bug Fixes

* svg redraws at 0.3 before 0.5 ([#340](https://github.com/webbertakken/studio-worker/issues/340)) ([813a6c2](https://github.com/webbertakken/studio-worker/commit/813a6c23303101382ed964dcd90b918791c96dd9))

## [0.4.51](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.50...studio-worker-v0.4.51) (2026-12-15)


### Bug Fixes

* svg draws again, sampled, after a loop ([#337](https://github.com/webbertakken/studio-worker/issues/337)) ([cea2323](https://github.com/webbertakken/studio-worker/commit/cea23238aab46565d2c69f475b93f2af6781f275))
* svg samples at 0.5, up to three draws ([#339](https://github.com/webbertakken/studio-worker/issues/339)) ([0f6cf20](https://github.com/webbertakken/studio-worker/commit/0f6cf2027239792871f857b9ef136b8e1413c93a))

## [0.4.50](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.49...studio-worker-v0.4.50) (2026-12-14)


### Features

* pass model options through to the engines ([#336](https://github.com/webbertakken/studio-worker/issues/336)) ([d840052](https://github.com/webbertakken/studio-worker/commit/d8400526631980427bf7fa734a2cbb0da2c48f62))


### Bug Fixes

* admission never waits on a busy warm model ([#335](https://github.com/webbertakken/studio-worker/issues/335)) ([cb42179](https://github.com/webbertakken/studio-worker/commit/cb421790c6596bbd20208538fb8094d0ea4c785a))
* **torch:** a looping magic prompt draws again ([#333](https://github.com/webbertakken/studio-worker/issues/333)) ([2487744](https://github.com/webbertakken/studio-worker/commit/2487744b6e5b3b8ac9793b16b34a3e0d1cb307cc))

## [0.4.49](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.48...studio-worker-v0.4.49) (2026-12-14)


### Features

* **music:** a song can loop on whole bars ([#329](https://github.com/webbertakken/studio-worker/issues/329)) ([a0d7e9f](https://github.com/webbertakken/studio-worker/commit/a0d7e9fa887deb6fefd5285655e11db0013c4c9d))


### Bug Fixes

* **torch:** a card other programs fill is retried ([#328](https://github.com/webbertakken/studio-worker/issues/328)) ([1b73e3f](https://github.com/webbertakken/studio-worker/commit/1b73e3fab1066d85af7ad721a6083baa275ab9eb))

## [0.4.48](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.47...studio-worker-v0.4.48) (2026-12-13)


### Features

* songs from words (acemusic engine) ([#323](https://github.com/webbertakken/studio-worker/issues/323)) ([901a467](https://github.com/webbertakken/studio-worker/commit/901a46711189e834a0e076a44d91443dd8329170))

## [0.4.47](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.46...studio-worker-v0.4.47) (2026-12-12)


### Features

* send the worker token on studio downloads ([#321](https://github.com/webbertakken/studio-worker/issues/321)) ([9003b1a](https://github.com/webbertakken/studio-worker/commit/9003b1afb9f54fc976fc000332d0c5c85184f5ac))

## [0.4.46](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.45...studio-worker-v0.4.46) (2026-12-12)


### Features

* follow the studio's announced URL ([#319](https://github.com/webbertakken/studio-worker/issues/319)) ([aba0bac](https://github.com/webbertakken/studio-worker/commit/aba0bac7969f19a7321a5fb6ad9539375dc65dc1))
* **torch:** Ideogram 4.6 dev for image jobs ([#317](https://github.com/webbertakken/studio-worker/issues/317)) ([9742ac4](https://github.com/webbertakken/studio-worker/commit/9742ac4c33d7d33236fc34b5eeb847a20e5f71b6))


### Bug Fixes

* **deps:** serde 1.0.230, 1.0.229 is yanked ([#320](https://github.com/webbertakken/studio-worker/issues/320)) ([369af06](https://github.com/webbertakken/studio-worker/commit/369af063cbd451a80ce776b8ee1a72d06f2e96be))

## [0.4.45](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.44...studio-worker-v0.4.45) (2026-12-06)


### Features

* **torch:** pictures to SVG with Unlimited-SVG ([#311](https://github.com/webbertakken/studio-worker/issues/311)) ([d97367e](https://github.com/webbertakken/studio-worker/commit/d97367e645a5614cfc8db5f37b459b455a10d7d5))


### Bug Fixes

* **deps:** move off yanked pin-project-lite 0.2.18 ([#312](https://github.com/webbertakken/studio-worker/issues/312)) ([317c47a](https://github.com/webbertakken/studio-worker/commit/317c47a333313376e31aabcb7e88e25c99ae33bd))
* **release:** always attach dist-manifest.json ([#309](https://github.com/webbertakken/studio-worker/issues/309)) ([49e4f9f](https://github.com/webbertakken/studio-worker/commit/49e4f9f08b3acb18177080dd3550f83ab331dced))

## [0.4.44](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.43...studio-worker-v0.4.44) (2026-12-01)


### Bug Fixes

* **sa3:** provision sa3.cpp v0.2.7 ([#307](https://github.com/webbertakken/studio-worker/issues/307)) ([0a9fb57](https://github.com/webbertakken/studio-worker/commit/0a9fb5790bf033662378f01c63ebe4e5afd3e692))

## [0.4.43](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.42...studio-worker-v0.4.43) (2026-12-01)


### Features

* accept the sound licence for the operator ([#305](https://github.com/webbertakken/studio-worker/issues/305)) ([58ef13f](https://github.com/webbertakken/studio-worker/commit/58ef13f2003b1c318c1aa431b826dcfd09ca4d56))

## [0.4.42](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.41...studio-worker-v0.4.42) (2026-12-01)


### Features

* offer sound behind the operator switch ([#300](https://github.com/webbertakken/studio-worker/issues/300)) ([d1320e1](https://github.com/webbertakken/studio-worker/commit/d1320e10de611278e256bda6ee67018070983a3c))

## [0.4.41](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.40...studio-worker-v0.4.41) (2026-12-01)


### Features

* sound effects from words (sa3 engine) ([#299](https://github.com/webbertakken/studio-worker/issues/299)) ([9df0ecc](https://github.com/webbertakken/studio-worker/commit/9df0ecc1d9968059bdef0f3627da3558d045215c))


### Bug Fixes

* **deps:** sha2 0.11.3, 0.11.2 is yanked ([#303](https://github.com/webbertakken/studio-worker/issues/303)) ([8e9b806](https://github.com/webbertakken/studio-worker/commit/8e9b8067c6d1fc1ea16d27f1eb1f844866e4db2c))

## [0.4.40](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.39...studio-worker-v0.4.40) (2026-11-22)


### Features

* machine id and studio contribution ([#289](https://github.com/webbertakken/studio-worker/issues/289)) ([0039b94](https://github.com/webbertakken/studio-worker/commit/0039b94dc625f28d62722e96f66ad85f19a12c23))
* show jobs done today and in total ([#287](https://github.com/webbertakken/studio-worker/issues/287)) ([afeafe8](https://github.com/webbertakken/studio-worker/commit/afeafe840c1540d4d48f4d0b4cf6946bc624ffd3))
* **vision:** assess picture clarity with CLIP-IQA+ ([#294](https://github.com/webbertakken/studio-worker/issues/294)) ([29ceb86](https://github.com/webbertakken/studio-worker/commit/29ceb86ba6c039c21cd0bfd00d860ca9670d3ff1))

## [0.4.39](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.38...studio-worker-v0.4.39) (2026-11-15)


### Features

* **sdcpp:** FLUX.1 clip_l and t5xxl file roles ([#285](https://github.com/webbertakken/studio-worker/issues/285)) ([8a2b3bd](https://github.com/webbertakken/studio-worker/commit/8a2b3bd311bd491fb6a8b495173c08f9c59dc274))

## [0.4.38](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.37...studio-worker-v0.4.38) (2026-11-15)


### Features

* warm image models on sd-server ([#281](https://github.com/webbertakken/studio-worker/issues/281)) ([423b915](https://github.com/webbertakken/studio-worker/commit/423b9151f58ae84ccea32a8baa5e9e9aeda44ec9))

## [0.4.37](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.36...studio-worker-v0.4.37) (2026-11-06)


### Bug Fixes

* **ci:** build Apple silicon releases on macos-15 ([#277](https://github.com/webbertakken/studio-worker/issues/277)) ([0c1b165](https://github.com/webbertakken/studio-worker/commit/0c1b165960c21d074b2611826ffb1b8cd41435e0))

## [0.4.36](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.35...studio-worker-v0.4.36) (2026-11-06)


### Features

* model_convert, ONNX conversion with a gate ([#274](https://github.com/webbertakken/studio-worker/issues/274)) ([fcf25f2](https://github.com/webbertakken/studio-worker/commit/fcf25f273472ad79c2842acfd51fca8d458168db))


### Bug Fixes

* **deps:** move off the yanked async-executor 1.14.0 ([#276](https://github.com/webbertakken/studio-worker/issues/276)) ([403c8f0](https://github.com/webbertakken/studio-worker/commit/403c8f06394ffe2836dc6e191e916eeafdbeb460))

## [0.4.35](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.34...studio-worker-v0.4.35) (2026-10-28)


### Bug Fixes

* **wake-word:** embed validation.py in the binary ([#266](https://github.com/webbertakken/studio-worker/issues/266)) ([75e1914](https://github.com/webbertakken/studio-worker/commit/75e1914ed8cfc2838455320bf5ab4e09a5d67af3))

## [0.4.34](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.33...studio-worker-v0.4.34) (2026-10-28)


### Bug Fixes

* **wake-word:** trainings survive a busy machine ([#264](https://github.com/webbertakken/studio-worker/issues/264)) ([ea4670e](https://github.com/webbertakken/studio-worker/commit/ea4670e66bb24e25c7f6c3ba4f96a162b99f1d2e))

## [0.4.33](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.32...studio-worker-v0.4.33) (2026-10-26)


### Features

* train wake words with the operator's voice ([#243](https://github.com/webbertakken/studio-worker/issues/243)) ([c22b61f](https://github.com/webbertakken/studio-worker/commit/c22b61f52b3a4e60ff6d933f048e8951d3ea15a4))
* wake word training (microWakeWord) ([#196](https://github.com/webbertakken/studio-worker/issues/196)) ([cc67e17](https://github.com/webbertakken/studio-worker/commit/cc67e177764f6bbf9383a6543bfe59ad6635fdb1))


### Bug Fixes

* build against egui 0.37, rfd 0.17, sha2 0.11 ([#234](https://github.com/webbertakken/studio-worker/issues/234)) ([8dd144a](https://github.com/webbertakken/studio-worker/commit/8dd144ae045869ded84b6d09329bd84dea1e8808))
* **deps:** hold ort at rc.13, no automerge ([#226](https://github.com/webbertakken/studio-worker/issues/226)) ([caeaa97](https://github.com/webbertakken/studio-worker/commit/caeaa979b59ca7fd8a42d36af663d8e9faef5f4a))
* **deps:** pin ort at rc.13 for parakeet-rs ([#210](https://github.com/webbertakken/studio-worker/issues/210)) ([928474b](https://github.com/webbertakken/studio-worker/commit/928474b1994e9f14e3bc552499601c7b67787549))
* **wake-word:** Dutch-aware, margin-safe cutoffs ([#209](https://github.com/webbertakken/studio-worker/issues/209)) ([e4169e5](https://github.com/webbertakken/studio-worker/commit/e4169e5434ac50490b12b28e75a163d563424df4))

## [0.4.32](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.31...studio-worker-v0.4.32) (2026-10-24)


### Features

* **stt-stream:** name the LAN address in grants ([#194](https://github.com/webbertakken/studio-worker/issues/194)) ([8004a46](https://github.com/webbertakken/studio-worker/commit/8004a46c05200945822ab574a3c652aece2557b4))

## [0.4.31](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.30...studio-worker-v0.4.31) (2026-10-24)


### Features

* **stt-stream:** serve the stream listener over TLS ([#192](https://github.com/webbertakken/studio-worker/issues/192)) ([d6a7105](https://github.com/webbertakken/studio-worker/commit/d6a7105b6b8c1a995e27f664ea360473bea65167))

## [0.4.30](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.29...studio-worker-v0.4.30) (2026-10-21)


### Bug Fixes

* run llama.cpp in a child process ([#190](https://github.com/webbertakken/studio-worker/issues/190)) ([e70ea78](https://github.com/webbertakken/studio-worker/commit/e70ea783e56dc0958875b7c6f91dc7c2580db893))

## [0.4.29](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.28...studio-worker-v0.4.29) (2026-10-21)


### Bug Fixes

* **torch:** budgets for a shared card, Pixal3D faces +Z ([#186](https://github.com/webbertakken/studio-worker/issues/186)) ([f3bae9e](https://github.com/webbertakken/studio-worker/commit/f3bae9e2e0945def32abb8bd4a43eda3891ab34a))

## [0.4.28](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.27...studio-worker-v0.4.28) (2026-10-21)


### Features

* cap the worker's memory on Linux ([#183](https://github.com/webbertakken/studio-worker/issues/183)) ([627938f](https://github.com/webbertakken/studio-worker/commit/627938f67310f33908e3f9abaf4af3762305b5ae))


### Bug Fixes

* reap trays the watchdog relaunches ([#185](https://github.com/webbertakken/studio-worker/issues/185)) ([749a26c](https://github.com/webbertakken/studio-worker/commit/749a26c6c7d7d9fc8a0fce5c82ff800e261dc467))

## [0.4.27](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.26...studio-worker-v0.4.27) (2026-10-21)


### Features

* image to 3D with a torch engine ([#181](https://github.com/webbertakken/studio-worker/issues/181)) ([01ed086](https://github.com/webbertakken/studio-worker/commit/01ed086769c69d6afdb317761d6e192a8aac8dc2))

## [0.4.26](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.25...studio-worker-v0.4.26) (2026-10-18)


### Bug Fixes

* advertise the model engines offers route to ([#178](https://github.com/webbertakken/studio-worker/issues/178)) ([a26a7ba](https://github.com/webbertakken/studio-worker/commit/a26a7bad528193c9ab7497f8ed16ce29d26aac46))

## [0.4.25](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.24...studio-worker-v0.4.25) (2026-10-16)


### Features

* vision detection and species classification ([#175](https://github.com/webbertakken/studio-worker/issues/175)) ([6820d10](https://github.com/webbertakken/studio-worker/commit/6820d105bd0f0802c378fa8d00c080100b421c64))

## [0.4.24](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.23...studio-worker-v0.4.24) (2026-10-15)


### Bug Fixes

* the auto-updater checks while a job runs ([#173](https://github.com/webbertakken/studio-worker/issues/173)) ([f8f64d6](https://github.com/webbertakken/studio-worker/commit/f8f64d6e2c765360d73fb844f0aad5c2037fbfa6))

## [0.4.23](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.22...studio-worker-v0.4.23) (2026-10-15)


### Bug Fixes

* admit transient jobs next to loaded models ([#171](https://github.com/webbertakken/studio-worker/issues/171)) ([a5d8072](https://github.com/webbertakken/studio-worker/commit/a5d80726791b89f95113b77825d151b9512acc3a))

## [0.4.22](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.21...studio-worker-v0.4.22) (2026-10-15)


### Bug Fixes

* Windows updates install in process ([#169](https://github.com/webbertakken/studio-worker/issues/169)) ([737ce27](https://github.com/webbertakken/studio-worker/commit/737ce272497946f61141742ab7ba292fbb12a5d1))

## [0.4.21](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.20...studio-worker-v0.4.21) (2026-10-15)


### Bug Fixes

* chat templates get strftime_now ([#167](https://github.com/webbertakken/studio-worker/issues/167)) ([6b5175e](https://github.com/webbertakken/studio-worker/commit/6b5175e5e13674a68492f3565fc20a2b5e5ed384))

## [0.4.20](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.19...studio-worker-v0.4.20) (2026-10-14)


### Bug Fixes

* child processes open no console window ([#164](https://github.com/webbertakken/studio-worker/issues/164)) ([8ed2725](https://github.com/webbertakken/studio-worker/commit/8ed27251f918551bad3ca4ebab41339f1a112ed4))

## [0.4.19](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.18...studio-worker-v0.4.19) (2026-10-13)


### Features

* **sdcpp:** apply model LoRA files ([#162](https://github.com/webbertakken/studio-worker/issues/162)) ([c1a4afb](https://github.com/webbertakken/studio-worker/commit/c1a4afba024b7b0996c40f88e5d2c1b653a47278))

## [0.4.18](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.17...studio-worker-v0.4.18) (2026-10-13)


### Bug Fixes

* **ui:** keep the tray alive and bring it back ([#159](https://github.com/webbertakken/studio-worker/issues/159)) ([95bce93](https://github.com/webbertakken/studio-worker/commit/95bce93c1aa7f3027e2e4d797bd86fa0f258a44e))
* **ws:** re-register when the studio revokes us ([#161](https://github.com/webbertakken/studio-worker/issues/161)) ([cc60779](https://github.com/webbertakken/studio-worker/commit/cc607795b68cea178ddd6328cf5c1e820c9263f4))

## [0.4.17](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.16...studio-worker-v0.4.17) (2026-10-12)


### Features

* chat models read images ([#157](https://github.com/webbertakken/studio-worker/issues/157)) ([672c6b3](https://github.com/webbertakken/studio-worker/commit/672c6b3d924fe9435464dad5689de50bd2d3db9b))

## [0.4.16](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.15...studio-worker-v0.4.16) (2026-10-07)


### Features

* **ui:** start with my machine toggle ([#154](https://github.com/webbertakken/studio-worker/issues/154)) ([d0450d3](https://github.com/webbertakken/studio-worker/commit/d0450d38de7511831a3b6eff729e6974c4cc5305))
* user presence and only-when-idle ([#156](https://github.com/webbertakken/studio-worker/issues/156)) ([3eee982](https://github.com/webbertakken/studio-worker/commit/3eee982a0059727696f366123da4c04a00db8699))

## [0.4.15](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.14...studio-worker-v0.4.15) (2026-10-07)


### Features

* **local-api:** edits with inline input images ([#152](https://github.com/webbertakken/studio-worker/issues/152)) ([e0f4bb4](https://github.com/webbertakken/studio-worker/commit/e0f4bb47859e02f819e58fb7bf30c2b97c254b5d))


### Bug Fixes

* correct config paths and approval link ([#151](https://github.com/webbertakken/studio-worker/issues/151)) ([dec8381](https://github.com/webbertakken/studio-worker/commit/dec8381fca7643ca38c5a18acccf5b5e21b79688))

## [0.4.14](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.13...studio-worker-v0.4.14) (2026-10-02)


### Bug Fixes

* **llama:** route llama.cpp logs through tracing ([#149](https://github.com/webbertakken/studio-worker/issues/149)) ([3f145b6](https://github.com/webbertakken/studio-worker/commit/3f145b6aa108c5b67cea18731d132bd643a02b95))
* **ui:** tray icon follows the worker ([#148](https://github.com/webbertakken/studio-worker/issues/148)) ([a13aa7a](https://github.com/webbertakken/studio-worker/commit/a13aa7a3be1fc752525d6216f2f0f8c6371a7fc1))

## [0.4.13](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.12...studio-worker-v0.4.13) (2026-10-02)


### Features

* CUDA release variant ([#146](https://github.com/webbertakken/studio-worker/issues/146)) ([c982f1d](https://github.com/webbertakken/studio-worker/commit/c982f1dcd967198b572aa6ef111855a21afc0e19))
* **stt-stream:** let clients end the utterance ([#143](https://github.com/webbertakken/studio-worker/issues/143)) ([e60d871](https://github.com/webbertakken/studio-worker/commit/e60d871828aca456c19ea322bf25819dad4963be))
* tray-only installs, UI follows updates ([#147](https://github.com/webbertakken/studio-worker/issues/147)) ([31797ac](https://github.com/webbertakken/studio-worker/commit/31797ac225b35d82881724b3aa17d543cc3504a5))

## [0.4.12](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.11...studio-worker-v0.4.12) (2026-09-27)


### Features

* **local-api:** drop chats past the caller deadline ([#142](https://github.com/webbertakken/studio-worker/issues/142)) ([af3935d](https://github.com/webbertakken/studio-worker/commit/af3935dfebc66f6067f8be64b3916411821f862a))

## [0.4.11](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.10...studio-worker-v0.4.11) (2026-09-26)


### Features

* **sdcpp:** serve Qwen-Image-2.1 removal ([#134](https://github.com/webbertakken/studio-worker/issues/134)) ([facb993](https://github.com/webbertakken/studio-worker/commit/facb993cd48bba57a98779c276d2f3106799c8e5))

## [0.4.10](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.9...studio-worker-v0.4.10) (2026-09-26)


### Features

* redesign the tray UI ([#138](https://github.com/webbertakken/studio-worker/issues/138)) ([7b6e725](https://github.com/webbertakken/studio-worker/commit/7b6e725369465ceb3f9ade1543992a9f9d7a0f97))
* streamed chat, tokenize and model reuse ([#135](https://github.com/webbertakken/studio-worker/issues/135)) ([de44738](https://github.com/webbertakken/studio-worker/commit/de44738e9f322162a85aa0296819b6cd5e6dcb11))


### Bug Fixes

* never race a supervised daemon ([#137](https://github.com/webbertakken/studio-worker/issues/137)) ([72b9433](https://github.com/webbertakken/studio-worker/commit/72b943327c4a1da62024eda40dd1a2cccdb531ba))

## [0.4.9](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.8...studio-worker-v0.4.9) (2026-09-26)


### Features

* AMD/Apple/Windows VRAM detection ([#123](https://github.com/webbertakken/studio-worker/issues/123)) ([1c97e18](https://github.com/webbertakken/studio-worker/commit/1c97e188a6027baa02281675bd35cdfba556a615))
* generic local API (chat/tts/stt/video) ([#124](https://github.com/webbertakken/studio-worker/issues/124)) ([95e6776](https://github.com/webbertakken/studio-worker/commit/95e67762893133a4efd023d07ff269aed58be5f9))
* GPU runtime preflight at startup ([#122](https://github.com/webbertakken/studio-worker/issues/122)) ([de22409](https://github.com/webbertakken/studio-worker/commit/de22409bd71d207c3f86ca7d103c73a4ff127ac5))
* infinite reconnect default + session state ([#118](https://github.com/webbertakken/studio-worker/issues/118)) ([dc4d8c3](https://github.com/webbertakken/studio-worker/commit/dc4d8c3ce7c4cef3ca0766be1b5c2ac63a6fffe5))
* local API auth + request hardening ([#110](https://github.com/webbertakken/studio-worker/issues/110)) ([a4dcbca](https://github.com/webbertakken/studio-worker/commit/a4dcbca8e2d6b86353749284e853c80472bb68d9))
* local API worker pool + honest healthz ([#117](https://github.com/webbertakken/studio-worker/issues/117)) ([fe2b286](https://github.com/webbertakken/studio-worker/commit/fe2b286d1053db49409453d9e437529645e381f7))
* mirror studio models into local catalog ([#125](https://github.com/webbertakken/studio-worker/issues/125)) ([c5ac537](https://github.com/webbertakken/studio-worker/commit/c5ac537efa64fe951401f1e915d11c00fe4cbacc))
* model download integrity + resume ([#112](https://github.com/webbertakken/studio-worker/issues/112)) ([e723373](https://github.com/webbertakken/studio-worker/commit/e723373f3aed47dbfdd2df57200b4bcffe90934e))
* model host, streaming speech, tray daemon ([#133](https://github.com/webbertakken/studio-worker/issues/133)) ([d0fc258](https://github.com/webbertakken/studio-worker/commit/d0fc258a78b175b8875b7a9429314da1e3ca8725))
* per-model download subdirs (sdcpp+onnx) ([#120](https://github.com/webbertakken/studio-worker/issues/120)) ([8b11209](https://github.com/webbertakken/studio-worker/commit/8b1120964b7ec174828f6478a9b744286f478970))
* shared one-job gate across all paths ([#116](https://github.com/webbertakken/studio-worker/issues/116)) ([236707b](https://github.com/webbertakken/studio-worker/commit/236707b9196e0707ed6d0f3ea78ff7d115cb456b))
* turnkey setup command ([#121](https://github.com/webbertakken/studio-worker/issues/121)) ([33fc4d8](https://github.com/webbertakken/studio-worker/commit/33fc4d8fc5ce4a5d00d1db50ea4b105f8a401896))
* verify auto-update installers by checksum ([#114](https://github.com/webbertakken/studio-worker/issues/114)) ([d5b7c0b](https://github.com/webbertakken/studio-worker/commit/d5b7c0bf28963d1e33fb059e6674d546bdd0638e))
* Windows LLM via subprocess llama-cli ([#127](https://github.com/webbertakken/studio-worker/issues/127)) ([252097c](https://github.com/webbertakken/studio-worker/commit/252097c092b48fb010d24e660c330e31e8107223))


### Bug Fixes

* atomic catalog saves + corrupt quarantine ([#115](https://github.com/webbertakken/studio-worker/issues/115)) ([a9943f1](https://github.com/webbertakken/studio-worker/commit/a9943f1d97cc46057c9c73bfc1cbe761b4b83288))
* **deps:** clear new advisories (crossbeam-epoch, quick-xml) ([#128](https://github.com/webbertakken/studio-worker/issues/128)) ([444ff0d](https://github.com/webbertakken/studio-worker/commit/444ff0dfd84f09c5640d42ee4135715895184a5a))
* pending-since + VRAM-clamped threshold ([#119](https://github.com/webbertakken/studio-worker/issues/119)) ([34ab1ec](https://github.com/webbertakken/studio-worker/commit/34ab1ecdd83fd1cc68c4583f9c16355cc6060d2e))
* **test:** accept Windows 'program not found' wording ([#130](https://github.com/webbertakken/studio-worker/issues/130)) ([ffd00fd](https://github.com/webbertakken/studio-worker/commit/ffd00fd53d5b615f83f87e2c827c9d05f2998e55))
* **test:** gate exe-park + colon-dir tests off Windows ([#131](https://github.com/webbertakken/studio-worker/issues/131)) ([66ac19e](https://github.com/webbertakken/studio-worker/commit/66ac19ede15977c53a3e9a63cc9b35add8810c08))
* **test:** make sysfs/service tests Windows-portable ([#129](https://github.com/webbertakken/studio-worker/issues/129)) ([7924f88](https://github.com/webbertakken/studio-worker/commit/7924f88c9dd90c4a211db8703527e959650ee5f7))
* **test:** separator-agnostic config_path assertion ([#132](https://github.com/webbertakken/studio-worker/issues/132)) ([abd8c11](https://github.com/webbertakken/studio-worker/commit/abd8c116e93ab9927a5eea0edb852ef3d7e6c98c))

## [0.4.8](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.7...studio-worker-v0.4.8) (2026-06-25)


### Features

* local image API + catalog + local queue ([#105](https://github.com/webbertakken/studio-worker/issues/105)) ([67155e3](https://github.com/webbertakken/studio-worker/commit/67155e392616b01aaddb0a1339ecdf40aaca2571))

## [0.4.7](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.6...studio-worker-v0.4.7) (2026-06-17)


### Bug Fixes

* name sd-cli inputs by content, decode jpeg ([#103](https://github.com/webbertakken/studio-worker/issues/103)) ([1faf145](https://github.com/webbertakken/studio-worker/commit/1faf1451a952c81d094c384d0be0213d80ed24d1))

## [0.4.6](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.5...studio-worker-v0.4.6) (2026-06-17)


### Features

* load-dynamic onnx runtime (cross-platform) ([#101](https://github.com/webbertakken/studio-worker/issues/101)) ([e4c7c74](https://github.com/webbertakken/studio-worker/commit/e4c7c7404dd8ede53096f6a2587cd4fced57571c))
* structured reject codes + sha256 verify ([#48](https://github.com/webbertakken/studio-worker/issues/48)) ([902b278](https://github.com/webbertakken/studio-worker/commit/902b2788d0f82b12da565f423cce3c0eb9dc2111))


### Bug Fixes

* avoid deadlock regenerating register secret ([#94](https://github.com/webbertakken/studio-worker/issues/94)) ([53949a5](https://github.com/webbertakken/studio-worker/commit/53949a59ee8b42a1ed1b8aa32b6d7f3993f94d2f))
* clean exit when stopped before approval ([#91](https://github.com/webbertakken/studio-worker/issues/91)) ([c383cf3](https://github.com/webbertakken/studio-worker/commit/c383cf38d8074c62cb2dacc9c6b6b63d5c44f27b))
* detect VRAM via nvidia-smi when sysfs lacks it ([#55](https://github.com/webbertakken/studio-worker/issues/55)) ([4547cab](https://github.com/webbertakken/studio-worker/commit/4547cabd501d2c916a6eb99981a7b409e1bf79aa))
* gate coverage_attribute so nightly llvm-cov builds ([#82](https://github.com/webbertakken/studio-worker/issues/82)) ([ec420e5](https://github.com/webbertakken/studio-worker/commit/ec420e573e349b46cb5f4a8bb0f75c5d8b1fba6f))
* link onnx static lib on older glibc (__isoc23) ([#50](https://github.com/webbertakken/studio-worker/issues/50)) ([8e8957f](https://github.com/webbertakken/studio-worker/commit/8e8957f46c20302f42ee2bd818522d2e3c447409))
* log onnx removal failures at engine target ([#57](https://github.com/webbertakken/studio-worker/issues/57)) ([94ef1e0](https://github.com/webbertakken/studio-worker/commit/94ef1e085adfa7ee4618e01ed1bd893d4902c2d0))
* log operator config applies via UI ([#74](https://github.com/webbertakken/studio-worker/issues/74)) ([3807b20](https://github.com/webbertakken/studio-worker/commit/3807b20218a5147272aa2a1a149448088824438f))
* log sdcpp unsupported-kind rejection ([#58](https://github.com/webbertakken/studio-worker/issues/58)) ([277fd88](https://github.com/webbertakken/studio-worker/commit/277fd88adc7a6bb4b178da06cc75084f73102dfd))
* log spawn error on failed service step ([#69](https://github.com/webbertakken/studio-worker/issues/69)) ([5510dbd](https://github.com/webbertakken/studio-worker/commit/5510dbd52901973bfdf54d59aee54b4d6f570cef))
* serialise llama backend init ([#46](https://github.com/webbertakken/studio-worker/issues/46)) ([1e5dd75](https://github.com/webbertakken/studio-worker/commit/1e5dd75f0688fe411f70dc055c994098f4901d3f))
* share temp-file guard, plug onnx leak ([#59](https://github.com/webbertakken/studio-worker/issues/59)) ([8a61ae5](https://github.com/webbertakken/studio-worker/commit/8a61ae5f1bb735ef6394084a3a520c1a5b386d26))
* ship pause/resume log; harden probe tests ([#87](https://github.com/webbertakken/studio-worker/issues/87)) ([c7319f9](https://github.com/webbertakken/studio-worker/commit/c7319f92d8e906c5b0598ac1362a71df567468b1))
* structure auto-register log breadcrumbs ([#73](https://github.com/webbertakken/studio-worker/issues/73)) ([a5c3ab7](https://github.com/webbertakken/studio-worker/commit/a5c3ab787b2960b72f44e72d1a02864b4c1d5b23))
* surface game + asset on offer log ([#97](https://github.com/webbertakken/studio-worker/issues/97)) ([102642c](https://github.com/webbertakken/studio-worker/commit/102642c6c51f2790a14c7b22623dead8d68e7255))
* surface HTTP body on failed WS upgrade ([#75](https://github.com/webbertakken/studio-worker/issues/75)) ([1e1619c](https://github.com/webbertakken/studio-worker/commit/1e1619cd4cc25ea984d2e4b721599d2c4639be88))
* surface log fields + warn on VRAM threshold ([#100](https://github.com/webbertakken/studio-worker/issues/100)) ([33996ee](https://github.com/webbertakken/studio-worker/commit/33996eee86d86e0147dabcf6815b6e07a1d76869))
* surface session error in reconnect log ([#56](https://github.com/webbertakken/studio-worker/issues/56)) ([20f310a](https://github.com/webbertakken/studio-worker/commit/20f310a66944dd30016d13b3c31b8adca77bd215))
* surface silent provision + WS failures ([#67](https://github.com/webbertakken/studio-worker/issues/67)) ([057a2c1](https://github.com/webbertakken/studio-worker/commit/057a2c196bbe4be3292bc641458405c21d7e22fb))
* surface silently-dropped probe/update data ([#95](https://github.com/webbertakken/studio-worker/issues/95)) ([6f69e43](https://github.com/webbertakken/studio-worker/commit/6f69e431442248e420a1b457ecb42a93fed68f78))
* warn on empty sd-cli URL override ([#70](https://github.com/webbertakken/studio-worker/issues/70)) ([2206ba8](https://github.com/webbertakken/studio-worker/commit/2206ba85eed7a8f7d1bc306a7d22d882e38fcafa))
* warn on model-download failure paths ([#64](https://github.com/webbertakken/studio-worker/issues/64)) ([bf55622](https://github.com/webbertakken/studio-worker/commit/bf55622fe7f1597a8e8c146a756a331df33ba9ad))
* Windows auto-update + start minimised ([#49](https://github.com/webbertakken/studio-worker/issues/49)) ([2f36f60](https://github.com/webbertakken/studio-worker/commit/2f36f60fcb8ee483b238fb96dcdada30623cac90))
* worker robustness improvements ([#47](https://github.com/webbertakken/studio-worker/issues/47)) ([5ac9ff4](https://github.com/webbertakken/studio-worker/commit/5ac9ff41591264425afcdcd0d01f595f10c2e5b7))

## [0.4.5](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.4...studio-worker-v0.4.5) (2026-06-04)


### Features

* add ONNX/LaMa object-removal image engine ([#42](https://github.com/webbertakken/studio-worker/issues/42)) ([e3f1681](https://github.com/webbertakken/studio-worker/commit/e3f16812f2a782e0cf645eff2e362af61f8a6dfc))

## [0.4.4](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.3...studio-worker-v0.4.4) (2026-06-03)


### Features

* vulkan preflight + first-class arm/intel ([#37](https://github.com/webbertakken/studio-worker/issues/37)) ([60bc8b4](https://github.com/webbertakken/studio-worker/commit/60bc8b456834c9f70ef8fdea90b56f93f094f9db))

## [0.4.3](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.2...studio-worker-v0.4.3) (2026-06-02)


### Bug Fixes

* **update:** parse component-prefixed release tags ([#34](https://github.com/webbertakken/studio-worker/issues/34)) ([1d00d43](https://github.com/webbertakken/studio-worker/commit/1d00d4312fa32aeac8ede442bff3e0f7f7702733))

## [0.4.2](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.1...studio-worker-v0.4.2) (2026-06-02)


### Features

* auto-provision sd-cli for image gen ([#32](https://github.com/webbertakken/studio-worker/issues/32)) ([5b8e5db](https://github.com/webbertakken/studio-worker/commit/5b8e5dbdaabdbeeabe9571099f8bb16be1cbd55c))

## [0.4.1](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.4.0...studio-worker-v0.4.1) (2026-06-02)


### Bug Fixes

* **build:** gate in-process llama.cpp off Windows so the release binaries link (UI + image + media still ship on Windows; Linux/macOS keep the LLM) ([#30](https://github.com/webbertakken/studio-worker/issues/30)) ([d3e446a](https://github.com/webbertakken/studio-worker/commit/d3e446a))


### Continuous Integration

* publish to crates.io on release tags so `cargo install studio-worker` tracks the latest release ([#29](https://github.com/webbertakken/studio-worker/issues/29)) ([82f90ed](https://github.com/webbertakken/studio-worker/commit/82f90ed))

## [0.4.0](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.3.0...studio-worker-v0.4.0) (2026-06-02)


### Features

* all platforms work out of the box: UI on by default, GTK-free Linux build (rustls + ksni), packaged backends + model auto-download, real Windows autostart ([#25](https://github.com/webbertakken/studio-worker/issues/25)) ([d40600f](https://github.com/webbertakken/studio-worker/commit/d40600f))
* reference/EDIT mode for instruction editors ([#26](https://github.com/webbertakken/studio-worker/issues/26)) ([e6b6abf](https://github.com/webbertakken/studio-worker/commit/e6b6abf))


### Bug Fixes

* **http:** log upload byte size on complete ([#24](https://github.com/webbertakken/studio-worker/issues/24)) ([08846b1](https://github.com/webbertakken/studio-worker/commit/08846b1))

## [0.3.0](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.2.1...studio-worker-v0.3.0) (2026-05-29)


### Features

* per-game image config + no-fallback policy ([#22](https://github.com/webbertakken/studio-worker/issues/22)) ([e7564af](https://github.com/webbertakken/studio-worker/commit/e7564af8185686c65c29252db98a242dc5b2353c))

## [0.2.1](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.2.0...studio-worker-v0.2.1) (2026-05-28)


### Features

* real image inference via stable-diffusion.cpp ([#17](https://github.com/webbertakken/studio-worker/issues/17)) ([3db534f](https://github.com/webbertakken/studio-worker/commit/3db534fc4d1a772590b33318a2f1de513bd241d2))


### Bug Fixes

* **types:** resolved_task fallback leaves width/height/steps at 0 ([#19](https://github.com/webbertakken/studio-worker/issues/19)) ([71052aa](https://github.com/webbertakken/studio-worker/commit/71052aa6c1a7dd0350ea5b5657ca70d971adf8ab))
* **ws:** send the full prompt on complete, not the 200-char preview ([#20](https://github.com/webbertakken/studio-worker/issues/20)) ([95a1240](https://github.com/webbertakken/studio-worker/commit/95a12403b9209cc58292969257332c118c55311d))

## [0.2.0](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.1.2...studio-worker-v0.2.0) (2026-05-25)


### ⚠ BREAKING CHANGES

* `bootstrap_token` and the `POST /workers/register` HTTP route are gone.  Existing configs round-trip (the field is ignored on load and dropped on next save).

### Features

* auto-register with operator approval ([#11](https://github.com/webbertakken/studio-worker/issues/11)) ([b5f2155](https://github.com/webbertakken/studio-worker/commit/b5f2155f77a0ebe4e55d6a862dae0333fba97785))
* **ws:** worker channel, replace HTTP polling ([#8](https://github.com/webbertakken/studio-worker/issues/8)) ([ba43424](https://github.com/webbertakken/studio-worker/commit/ba43424658091a479124fdf33e738b48c7cf6fcf))

## [0.1.2](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.1.1...studio-worker-v0.1.2) (2026-05-25)


### Features

* friendly hint when register can't reach the api ([#3](https://github.com/webbertakken/studio-worker/issues/3)) ([6ab122e](https://github.com/webbertakken/studio-worker/commit/6ab122ea18ec1979c91c1c407ecae9724a5b017f))
* opt-in sentry + structured tracing pass ([#5](https://github.com/webbertakken/studio-worker/issues/5)) ([cd08513](https://github.com/webbertakken/studio-worker/commit/cd0851393c3bc10fa36a296f67fffb168527928b))
* **ui:** native egui desktop UI + tray + autostart ([#7](https://github.com/webbertakken/studio-worker/issues/7)) ([4ae6c08](https://github.com/webbertakken/studio-worker/commit/4ae6c08af37c2d83bda10b9fe8f23f7423269105))

## [0.1.1](https://github.com/webbertakken/studio-worker/compare/studio-worker-v0.1.0...studio-worker-v0.1.1) (2026-05-16)


### Features

* initial release of studio-worker ([9da42a0](https://github.com/webbertakken/studio-worker/commit/9da42a01b453b4dee4db7fb627d8704ef6545844))
* multi engine composes per-modality backends ([d5c2034](https://github.com/webbertakken/studio-worker/commit/d5c203470f20ad54615383e948f13ad4f2f0dcc3))
* multi-modal tasks, auto-update, 93% coverage ([9be920c](https://github.com/webbertakken/studio-worker/commit/9be920cd4494d59ae6b7f8b8fec4db174dd53283))
* real engines (llama, whisper, candle SD, video GIF, TTS) ([d0e32af](https://github.com/webbertakken/studio-worker/commit/d0e32afa645b354bdf41d7cc203afc5b711043a9))

## Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
