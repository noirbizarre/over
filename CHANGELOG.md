# Changelog

All notable changes to this project will be documented in this file.

This project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.19.0](https://github.com/noirbizarre/over/compare/0.18.0..0.19.0) - 2027-01-02

### 💫 Features

- **cli**  🚨 **breaking** Add --color and --no-color and use the same color rules everywhere ([#549](https://github.com/noirbizarre/over/issues/549)) - ([1c39b9d](https://github.com/noirbizarre/over/commit/1c39b9d52a611500f7c98a2aedb7c6d70d8835c9))
- **cli**  🚨 **breaking** Add --color and --no-color and use the same color rules everywhere - ([1c2b163](https://github.com/noirbizarre/over/commit/1c2b163cb23711e8565a4b14db0cede12764458f))
- **sync**  🚨 **breaking** Add what is missing from the target of an applied overlay ([#548](https://github.com/noirbizarre/over/issues/548)) - ([c7999b1](https://github.com/noirbizarre/over/commit/c7999b177d6aec4358fb5daad2c614c89d72d128))

### 🐛 Bug Fixes

- **git** Set the upstream of declared worktree branches ([#544](https://github.com/noirbizarre/over/issues/544)) - ([2c82853](https://github.com/noirbizarre/over/commit/2c8285389360c02f58c7562172d25ed2f4ae36de))

### 🔨 Refactor

- **git** Drop the futures dependency - ([de01f20](https://github.com/noirbizarre/over/commit/de01f2049906f4a5ff4ca3f2cd6906dc29eb7082))

### 🎨 Style

- **cli** Color and wrap the help as the template does - ([08c1b95](https://github.com/noirbizarre/over/commit/08c1b959cc461810e62ef892542d2b888bb800b2))
- **ui** Show clone progress and accepted passwords as choisir 0.5.1 does ([#545](https://github.com/noirbizarre/over/issues/545)) - ([4dafd3b](https://github.com/noirbizarre/over/commit/4dafd3b75e6c70c0e9eb2df663eb36fd56e5026a))

### 🏗️ Build

- **deps** Update the Cargo dependencies - ([283a6b1](https://github.com/noirbizarre/over/commit/283a6b15b1b2a33889696110baa6e0ba50db028c))
- **mise** Update the locked tools - ([017f4bd](https://github.com/noirbizarre/over/commit/017f4bd11a8211b65f9a10ac28de0b4e8d38eeef))
- Merge template updates - ([af49450](https://github.com/noirbizarre/over/commit/af494505fa6e7d3de54db64cb2d146bb79bd6bd6))
- Merge template updates - ([6a75e2c](https://github.com/noirbizarre/over/commit/6a75e2c4b6f4dc8a0bc5e333ad000e84b8e0c545))

### Tpl

- Render rust at main - ([1d475ee](https://github.com/noirbizarre/over/commit/1d475ee9d716e32396de1fcc53b7cc288e46108d))
- Render rust at main - ([cee8138](https://github.com/noirbizarre/over/commit/cee81383e0e883f4287c50e38391c762ee0c9ee9))

## [0.18.0](https://github.com/noirbizarre/over/compare/0.17.1..0.18.0) - 2026-12-28

### 💫 Features

- **commit**  🚨 **breaking** Record virtual checkout commits on a host branch ([#524](https://github.com/noirbizarre/over/issues/524)) - ([ccee927](https://github.com/noirbizarre/over/commit/ccee927bbf4e105b882ea0f7d2719d60e9fb30cf))
- **status** Hide the Changes section when nothing changed ([#529](https://github.com/noirbizarre/over/issues/529)) - ([5fd66af](https://github.com/noirbizarre/over/commit/5fd66af506264a609fee4669914edc44ea27292c))
- Configure the default source branch of virtual checkouts ([#539](https://github.com/noirbizarre/over/issues/539)) - ([f9e15b4](https://github.com/noirbizarre/over/commit/f9e15b433b046d1819a0b2993150aa10b42aa0d9))
-  🚨 **breaking** Let each virtual checkout track its own source branch ([#533](https://github.com/noirbizarre/over/issues/533)) - ([9beaeb0](https://github.com/noirbizarre/over/commit/9beaeb0eaf198fcf9847fc6102fee8a3e0dfa429))

### 🐛 Bug Fixes

- **add** Preview recorded links and encrypted files in --dry-run - ([5ca9d4d](https://github.com/noirbizarre/over/commit/5ca9d4dfe03eacf19f70e8cd18b828c85035fc0a))
- **add** Refuse to replace different overlay content without --force - ([621c0e7](https://github.com/noirbizarre/over/commit/621c0e73326fe314c7aa1df3faf2bfa18efd91c7))
- **add** Use an existing file name literally before reading it as a pattern - ([09e9cc5](https://github.com/noirbizarre/over/commit/09e9cc59895a6bb31c1fcba402f51ab7d378c786))
- **apply** Flush the directory after publishing a rendered file - ([973b551](https://github.com/noirbizarre/over/commit/973b551f8d0e874ec647ea9bcd8fe8f7911ef68f))
- **apply** Keep untracked files when a checkout would become a directory link - ([760265f](https://github.com/noirbizarre/over/commit/760265f13ddca5a153caaf521667cb31ace8da68))
- **apply** Isolate the conflict diff from inherited Git variables - ([62980a0](https://github.com/noirbizarre/over/commit/62980a039184011081c6c45c46b2040acc36f793))
- **apply** Report binary files instead of failing the conflict diff - ([c4324b4](https://github.com/noirbizarre/over/commit/c4324b45ba1ba5876e9dc95cb42649909d66c9a4))
- **apply** Do not absorb into a read-only overlay file - ([62be579](https://github.com/noirbizarre/over/commit/62be57912be4903930cca43635ffc360ffd2d2ad))
- **apply** Report overlay directories that cannot be read - ([c45dbf2](https://github.com/noirbizarre/over/commit/c45dbf2f1b3095970a114c71d3be6cd76c1c86b5))
- **apply** Absorb files while the host branch has unsynced commits - ([d543f66](https://github.com/noirbizarre/over/commit/d543f6610bdc4fee971e45c91320c02a5501e6e8))
- **aur** Drop the zlib dependency the binaries do not have - ([bce9d6d](https://github.com/noirbizarre/over/commit/bce9d6dd73b216866ec379547ba50202747d3ba6))
- **checkout** Stop borrowing the target root of a deleted collection - ([6591681](https://github.com/noirbizarre/over/commit/65916810738aa3e8bf8d0b347e0ba5bcecb1af5b))
- **checkout** Refuse to record content when the tracked branch protects more files - ([cd204ae](https://github.com/noirbizarre/over/commit/cd204aea8f249d83868ef1400dc7d436ab5427b2))
- **cli** Accept --sudo on over branch and over switch, as their warning suggests - ([31b5f21](https://github.com/noirbizarre/over/commit/31b5f21cc6d9747a865055bd764aca3f6c06ecf0))
- **cli** Fail lint, doctor and git status when their report cannot be written - ([0f0ab18](https://github.com/noirbizarre/over/commit/0f0ab18b72b838448122e144b9a1165d822ebf2d))
- **cli** Record debug messages in the diagnostic log without --debug - ([6b201a2](https://github.com/noirbizarre/over/commit/6b201a284b1e24327ee4e2292e2c550cecbe351c))
- **cli** Offer -o and --sudo where sibling commands do, and reword a cancellation - ([c11bad7](https://github.com/noirbizarre/over/commit/c11bad719de321bfc93d3fbd01ad8d067e11b266))
- **cli** Write results and notices through the shared output functions - ([e1b0970](https://github.com/noirbizarre/over/commit/e1b0970d7f9c84b5b206faf7a0530056945103f0))
- **cli** Report unreadable entries and failed dry-run output - ([03e00c4](https://github.com/noirbizarre/over/commit/03e00c47182878dda2794c51176ad96ee7acae93))
- **cli** Expand ~ in every path option and prompt - ([8ef467f](https://github.com/noirbizarre/over/commit/8ef467f98cf9b2ea5e39945603fcee1672da4615))
- **cli** Fall back to defaults instead of prompting without a terminal - ([ffe0ff8](https://github.com/noirbizarre/over/commit/ffe0ff880799e1bc857149571c1fa25e640664a1))
- **cli** Use the recorded target root in git mount - ([1181c8f](https://github.com/noirbizarre/over/commit/1181c8f18756f6dbcd00b2d7f6b2d4382e8c5b7c))
- **cli** Expand a quoted ~ in status, diff and commit operands - ([7b72033](https://github.com/noirbizarre/over/commit/7b720336b503ccfa21f05eeaa49d75f48f781277))
- **cli** Use the recorded target root in every command - ([c74e0af](https://github.com/noirbizarre/over/commit/c74e0af77f649b9ede7ef5037ad475175e447086))
- **cli** Expand ~ in roots and skip empty unapply confirmations - ([e762524](https://github.com/noirbizarre/over/commit/e762524ca6aae30ea2589da8fa31b2187e3c9234))
- **cli** Accept a directory without a descriptor as an overlay operand - ([7712cc5](https://github.com/noirbizarre/over/commit/7712cc5be76a5f6175c27c5940b95a24019a1071))
- **cli** Resolve the target root the same way across commands - ([21efaac](https://github.com/noirbizarre/over/commit/21efaacd6c6c4752a9cfa1dec03da40bb5c47afe))
- **commit** Name --message and --no-prompt when there is no terminal to ask - ([122db15](https://github.com/noirbizarre/over/commit/122db15c6aeaa787b6383f808a28e78cf3878d17))
- **commit** Refuse when any worktree has the host branch checked out - ([740a16c](https://github.com/noirbizarre/over/commit/740a16c108e28d073310ffc85a43ef4cf211e679))
- **crypt** Expand ~ in an identity path typed at the unlock prompt - ([a64e171](https://github.com/noirbizarre/over/commit/a64e1717cda1fdd5498a9a11233df1c1f6ef2f32))
- **crypt** Write encrypted destinations through the same checked writer with or without sudo - ([e9976f4](https://github.com/noirbizarre/over/commit/e9976f437cd648b45b684fdae9da8dc10e386eee))
- **crypt** Expand ~ in operands wherever the command runs - ([811aa90](https://github.com/noirbizarre/over/commit/811aa904697368728dec94ee2e21dcede4dab687))
- **crypt** Report that native secrets stay encrypted in crypt list - ([44cafe3](https://github.com/noirbizarre/over/commit/44cafe36624e8c9cc6fc4e94abd4676a074cbfaa))
- **crypt** Refuse to lock over Git-ignored protected plaintext - ([45004a4](https://github.com/noirbizarre/over/commit/45004a4062c295a237baa69e31dea01c06750bfd))
- **crypt** Tolerate unrelated file names that are not UTF-8 - ([ef55d78](https://github.com/noirbizarre/over/commit/ef55d78ed304da018e90e0af8424ef2e24a47ecf))
- **crypt** Let lock and unlock ignore executable bits when Git does - ([a59e8f9](https://github.com/noirbizarre/over/commit/a59e8f9f4c791ba0e53523b977ee3974c5d33797))
- **devcontainer** Refuse base images older than the supported versions - ([63d8592](https://github.com/noirbizarre/over/commit/63d85921831424431ab79acd6e6dcb3c45599991))
- **diff** Keep stdout for patches when no overlay is found - ([963e62e](https://github.com/noirbizarre/over/commit/963e62e57f0de4ad467cdb8044f87d324e290495))
- **diff** Show the ownership drift that status reports - ([d55fa12](https://github.com/noirbizarre/over/commit/d55fa12dd16e9f80f7940281af93f676dada04c4))
- **doctor** Report unreadable records and paths instead of failing or calling them removed - ([94bcc77](https://github.com/noirbizarre/over/commit/94bcc773af9a49a191521a057ac11a56456ab155))
- **doctor** Name the overlay behind every counted configuration finding - ([c4d9007](https://github.com/noirbizarre/over/commit/c4d90076c518fd3e38de2fe2df4eb3bb8075ed16))
- **doctor** Inspect what an expected overlay uses - ([ddcafdb](https://github.com/noirbizarre/over/commit/ddcafdb5b06365e63cf32cfae9cb26619de62156))
- **exclude** Replace the host exclude file atomically under its lock - ([035e123](https://github.com/noirbizarre/over/commit/035e123b77c23fc7d4f475233ab7560c3ad151b4))
- **git** Name the locked file and flush the directory after publishing - ([b3669a3](https://github.com/noirbizarre/over/commit/b3669a329b7afe92e8112322f90498bc3ba74fd0))
- **git** Refuse options that over git config set ignored - ([53554d5](https://github.com/noirbizarre/over/commit/53554d5ac02a9049b3dfa64e3acbb7e74c2b5d60))
- **git** Resolve over git config against the recorded target root - ([b77c2d1](https://github.com/noirbizarre/over/commit/b77c2d11c0f5d0cc9b269b588d42b37d1ac50b1d))
- **git** Count a link as managed only when it names the overlay source - ([2e6d8dd](https://github.com/noirbizarre/over/commit/2e6d8ddb07af44b3495b3f683cb6c2609dedaf45))
- **git** Infer the overlay under the selected target root - ([2700d4b](https://github.com/noirbizarre/over/commit/2700d4b4a98514996ce219966f08eb883749d111))
- **git-add** Handle nested repositories and report what was added as over add does - ([9988166](https://github.com/noirbizarre/over/commit/9988166a6740705fa3cb69d958a21c1c2054e1a1))
- **git-config** Create new configuration files with the umask mode - ([ab5be17](https://github.com/noirbizarre/over/commit/ab5be171d81fdef854f3fd74766d5267aa31b894))
- **init** Quote suggested commands and abbreviate paths in messages - ([7ba011b](https://github.com/noirbizarre/over/commit/7ba011b1f93f74b6078288f9a50dddfd80be9cd4))
- **init** Report a checkout left locked on stderr - ([5728e67](https://github.com/noirbizarre/over/commit/5728e67235444a47f7dee37886e0d0b1131a10d9))
- **lint** Report the root overlay as an empty string in JSON findings - ([0c0fd72](https://github.com/noirbizarre/over/commit/0c0fd72af7f64e8a428b07c8758680934b96c192))
- **lint** Warn about root-only settings declared below the root - ([819929a](https://github.com/noirbizarre/over/commit/819929a2bb20d41bd3e88256a83a322e10ea4b48))
- **lint** Say that only one of several descriptor files is read - ([96758ab](https://github.com/noirbizarre/over/commit/96758abe44c7753a849f607c4d885617d9b31cd0))
- **lint** Skip descriptors inside .git and .over - ([234aea4](https://github.com/noirbizarre/over/commit/234aea4cf6250a18a3016bd9f3ac9a3479c57ca5))
- **mount** Publish edited declarations atomically - ([4b6091c](https://github.com/noirbizarre/over/commit/4b6091c72747ff9732808496e5e15714a0a8b590))
- **mount** Create a new descriptor in the preferred format - ([6a9c78e](https://github.com/noirbizarre/over/commit/6a9c78ed06995d2de4ca646a8dbaf57d0e61213f))
- **mount** Refuse an overlay with several descriptors - ([ec70f99](https://github.com/noirbizarre/over/commit/ec70f99bb34602879b90c619200c0da4f4f5ef59))
- **mv** Accept either spelling of a target reached through a symlink - ([a2962db](https://github.com/noirbizarre/over/commit/a2962dbe2d96fa02e5a1c1167bd1ff61e5692e29))
- **new** Replace an existing descriptor atomically - ([0ea8601](https://github.com/noirbizarre/over/commit/0ea8601aedf6519553f8f99679494c658f8c0a1e))
- **new** Refuse to create a second overlay descriptor - ([13ed8e5](https://github.com/noirbizarre/over/commit/13ed8e5a3334d0daadf2484731840d2e6ee3eb62))
- **new** Warn about selected repositories that have no origin to declare - ([9dc55db](https://github.com/noirbizarre/over/commit/9dc55dbc8d53a91df0132e40935970cf21ba4d63))
- **new** Say what would be created under --dry-run - ([921d439](https://github.com/noirbizarre/over/commit/921d439aabe0e3234098c77aa49595516d2fccb3))
- **overlay** List every rules assignment and stop calling target required in errors - ([8784eb0](https://github.com/noirbizarre/over/commit/8784eb0a2c0bb9e9934186df29eeee9db6505fd2))
- **overlays** Refuse the Git directory as an overlay name - ([dbd01c3](https://github.com/noirbizarre/over/commit/dbd01c39b4bcaeeb38d69d5a4874a542849fba94))
- **overlays** Name the sidecar an entry was read from - ([8c43a36](https://github.com/noirbizarre/over/commit/8c43a362b3f9b8ccadbfadbd83c4be20976a6871))
- **restore** Stop announcing 'Would restore' during a real run - ([9621b60](https://github.com/noirbizarre/over/commit/9621b605851e153cc2a7ebf82d6a487cfdc4ee59))
- **secret** Mention OVER_SECRET only for legacy Age secrets that fail to decrypt - ([7d88a00](https://github.com/noirbizarre/over/commit/7d88a00b0f4ee88323c0feb61cb05822ba6e3774))
- **secret** Stop suggesting OVER_SECRET for a secret value - ([f574ead](https://github.com/noirbizarre/over/commit/f574ead0448297e5303931761c4f14dedbe987ad))
- **secrets**  🚨 **breaking** Refuse to add secrets before repository encryption is set up - ([f1b7b95](https://github.com/noirbizarre/over/commit/f1b7b954289f83fa1f8e0102c7a6b7421df31dae))
- **shell** Change directory when --log-file precedes cd - ([f8e4603](https://github.com/noirbizarre/over/commit/f8e460349cff3c2910dfcd6872bbc9344ea2e748))
- **state** Flush state files to disk before replacing them - ([405065a](https://github.com/noirbizarre/over/commit/405065a28353663b1c945929e58b5f70066e7f75))
- **status** Describe virtual checkouts in their own terms - ([b922d02](https://github.com/noirbizarre/over/commit/b922d0229bb2fbee4e72ba100034689d2ef49760))
- **status** Match each status symbol to its severity - ([3655aff](https://github.com/noirbizarre/over/commit/3655aff1bab472c1ac9cdcf545ebe99e44a3c3ab))
- **status** List applied overlays that discovery omits - ([d88b98b](https://github.com/noirbizarre/over/commit/d88b98b3cccb70f4d227f0f9286eacfade30a522))
- **switch** Stop mentioning an overlay prompt that does not exist - ([747769e](https://github.com/noirbizarre/over/commit/747769e5f97cfdbe45e6b9ec4df0b97f636c9657))
- **switch**  🚨 **breaking** Never switch the host overlay as a fallback - ([98cc2bc](https://github.com/noirbizarre/over/commit/98cc2bc86463bdb94082a8ae551888a8b34f7cfb))
- **sync** Reconcile an overlay once however its name is spelled - ([8b87f78](https://github.com/noirbizarre/over/commit/8b87f781ddec069059cbfb7ea49c95032f750832))
- **sync** Clear every inherited Git routing variable before merging - ([cc479bb](https://github.com/noirbizarre/over/commit/cc479bb191e6b7955ba03c82977838633b203217))
- **sync** Refresh checkouts from the host branch, not HEAD - ([e840e0c](https://github.com/noirbizarre/over/commit/e840e0c0aaa819358de86d33b41acd823aeaeb73))
- **templating** Ignore environment variables that are not Unicode - ([465f3ea](https://github.com/noirbizarre/over/commit/465f3eafdcfeafd5cd9650b2b9bf01031681b7db))
- **templating** Give every command the same allowOverlays - ([65a5747](https://github.com/noirbizarre/over/commit/65a5747ea29d511df7b3b27bde00ea3a04402740))
- **unapply** Advise apply for a broken checkout - ([a658e2f](https://github.com/noirbizarre/over/commit/a658e2feb0453d5de655f0a3bdc902d283255030))
- **unapply** Remove outdated generated links that over created - ([1e94d6c](https://github.com/noirbizarre/over/commit/1e94d6c4cc51b334360e7e4075e7ed8f432eeee3))
- **unapply** Report an already unapplied checkout as absent - ([6a6e0f3](https://github.com/noirbizarre/over/commit/6a6e0f3b59f3d757705cd90f2ae3f40f8759cdf2))
- **windows** Keep the elevated encrypted write and skip a Unix-only test - ([364db8f](https://github.com/noirbizarre/over/commit/364db8ff4cd64e3838c891e74b7a9e1e4fb13ba6))
-  🚨 **breaking** Prevent file loss and align command behavior with the documentation ([#541](https://github.com/noirbizarre/over/issues/541)) - ([f8781d4](https://github.com/noirbizarre/over/commit/f8781d4669a320ee50930cc2ad195ab57616755a))
-  🚨 **breaking** Protect encrypted content and align command behavior with the documentation ([#536](https://github.com/noirbizarre/over/issues/536)) - ([081fc51](https://github.com/noirbizarre/over/commit/081fc51af51967e9181f959800f4b4aeadf0eab0))
-  🚨 **breaking** Protect user files and align command behavior with the documentation ([#532](https://github.com/noirbizarre/over/issues/532)) - ([b154b4f](https://github.com/noirbizarre/over/commit/b154b4f4a63bb8a6c6d00add2c782b32c875f0af))
- Make commands, help and documentation behave consistently ([#526](https://github.com/noirbizarre/over/issues/526)) - ([364235e](https://github.com/noirbizarre/over/commit/364235ed435debce175b6f262bf0da3e3188db25))

### ⚡ Performance

- **apply** Run exclude and checkout metadata work off the async executor - ([ed33c25](https://github.com/noirbizarre/over/commit/ed33c25f8a77eca0ae6d3708ad92fe3199cd3618))
- **crypt** Run credential commands as blocking sections - ([832bda2](https://github.com/noirbizarre/over/commit/832bda23d7f6a5618bbf3722e8a91b2ce83aa9a7))

### 🔨 Refactor

- **actions** Link files and directories with one action - ([c61b21d](https://github.com/noirbizarre/over/commit/c61b21d7166cd51de38f8c5920ba8a5da6dabd47))
- **actions** Remove functions only tests reached - ([96f0131](https://github.com/noirbizarre/over/commit/96f0131b9886cfd173939ef808014d57d63a84a4))
- **apply** Share one path with and without --skip - ([cdb328b](https://github.com/noirbizarre/over/commit/cdb328bf7e443f111447998152ac9e5626f017a1))
- **checkout** Remove the comparison and commit code only tests ran - ([be07c90](https://github.com/noirbizarre/over/commit/be07c903ebf996ad3f014055c5a11e4ad152f5d4))
- **cli** Ask one helper whether a terminal is available - ([80ca414](https://github.com/noirbizarre/over/commit/80ca414159fbcb1e988eeaab95c1aef1cf7d703a))
- **cli** Keep blocking work off the async executor - ([0cc244d](https://github.com/noirbizarre/over/commit/0cc244d6436d1302b5687aa3bfd4a20f4913705c))
- **cli** Select reported overlays in one place - ([47e7488](https://github.com/noirbizarre/over/commit/47e7488661e9d223dec58e56e0a1f9670e29d0b4))
- **cli** Declare --target once - ([2a2e514](https://github.com/noirbizarre/over/commit/2a2e514bc545f0c7f595d8f1573c28f23b03757e))
- **crypt** Start recovery journals through one function - ([93b6f31](https://github.com/noirbizarre/over/commit/93b6f313c3d7580b8e57026553c592316155aee5))
- **crypt** Remove access functions only tests reached - ([130b9df](https://github.com/noirbizarre/over/commit/130b9dfc740fa3430387c15f81022997b4dac1e2))
- **crypt** Remove the superseded key rotation - ([23c54da](https://github.com/noirbizarre/over/commit/23c54da0416b9c109d60561aa89ef59311b2b4a0))
- **crypt** Drop the conversion of snapshots without a manifest - ([6f72608](https://github.com/noirbizarre/over/commit/6f726083ed83a77655ac47327ea5184c3f04cf36))
- **desired** Read the overlay name from Provenance - ([8149086](https://github.com/noirbizarre/over/commit/8149086d0fbe42fea12fa6d37a41a78ac68eb683))
- **diff** Remove the unused reconciliation report - ([8d29eb3](https://github.com/noirbizarre/over/commit/8d29eb320262bd3bc873349c7b68f83c864e3e77))
- **exec** Prepare an overlay context in one place - ([d83307a](https://github.com/noirbizarre/over/commit/d83307abf12d333d678a7a6e4da6699cb8ff243d))
- **exec** Remove the unread progress bar from the context - ([7a3e26f](https://github.com/noirbizarre/over/commit/7a3e26f367aec529dc9bf4561fe4898c122df660))
- **git-exclude** Keep one reconcile, diagnose and repair interface - ([8ad2d88](https://github.com/noirbizarre/over/commit/8ad2d88216addd3da20619da281ed1f37bbc1134))
- **git-mount** Move repository mounting out of the CLI layer - ([95a57ae](https://github.com/noirbizarre/over/commit/95a57ae66778500067363d4ab30b64d7eda1e802))
- **init** Accept a missing root descriptor on one path - ([0309d16](https://github.com/noirbizarre/over/commit/0309d16ae1253bb735b8e42669ebba4587f0edd7))
- **materialize** Pick the backend with an exhaustive match - ([8d685c4](https://github.com/noirbizarre/over/commit/8d685c4a8e1708710b2c3c5114650ee21417434d))
- **overlays** Build the hook context for apply and sync in one place - ([46121c4](https://github.com/noirbizarre/over/commit/46121c448c60ff94308cbb8b8a6a03a7b223d816))
- **partial** Write managed blocks through one path - ([f0cb38b](https://github.com/noirbizarre/over/commit/f0cb38b97ac1a7989e31c892c6a199a8a21ad536))
- **rules** Remove the directory flag that path rules ignored - ([5980f89](https://github.com/noirbizarre/over/commit/5980f896982abd156f63b3c662119ba48eecc952))
- **status** Drop checks that could not apply in over git status - ([c78b7a0](https://github.com/noirbizarre/over/commit/c78b7a059c8b4d65087801b4b6f902c9e7dde4f1))
- **xdg** Keep one update and one read path for state files - ([831be2b](https://github.com/noirbizarre/over/commit/831be2b65118112fb6d809c3ece70ed157121288))
-  🚨 **breaking** Remove the handling of deprecated and removed settings ([#540](https://github.com/noirbizarre/over/issues/540)) - ([4932343](https://github.com/noirbizarre/over/commit/4932343d65fafe43f359c52ff1723f299dfb0c23))
- Follow the import, unwrap and dropped-error conventions - ([f2213eb](https://github.com/noirbizarre/over/commit/f2213ebe4e3baac1e8d310b02a9695822ba0f5a5))
- Keep tree building and history walks off the async runtime - ([febf815](https://github.com/noirbizarre/over/commit/febf8159d19b51eeb1b38e6bd45cb635f4766220))
- Remove duplicated code and make commands report the same results ([#527](https://github.com/noirbizarre/over/issues/527)) - ([1bfd446](https://github.com/noirbizarre/over/commit/1bfd446507b1f95baf9778decda98727f125df8e))
- Share optional reads, permission bits and index entries - ([28f9683](https://github.com/noirbizarre/over/commit/28f96838be8bc8a61e7085d1bbf36a8b2f802268))
- Remove test-only wrappers and unused terminal constants - ([26db3e8](https://github.com/noirbizarre/over/commit/26db3e81bdb38df601fac0d7cf38eb57c960a589))
- Remove helpers no command calls - ([f105af7](https://github.com/noirbizarre/over/commit/f105af79b08686a522357db78b595fa79174ed77))

### 📚 Documentation

- **add** Say that --crypt needs the tracked branch checked out - ([b4ed509](https://github.com/noirbizarre/over/commit/b4ed5090347cab09e4245d4183049f94ea176530))
- **adr** Link the decision record that supersedes ADR-014's scope - ([33d4dea](https://github.com/noirbizarre/over/commit/33d4dea3b8724ec0f0c909c98d02f545354a4658))
- **adr** Record the wider scope of permission rules (ADR-020) - ([27f3cca](https://github.com/noirbizarre/over/commit/27f3ccac14113e49d83753f12f265b23ccc19a25))
- **adr** Point ADR-030 and ADR-035 at the decisions that amend them - ([459bc7d](https://github.com/noirbizarre/over/commit/459bc7d35f40a76af8f56d21106c1cbfec0d6141))
- **adr** Record that status reports provisioning for root repositories (ADR-021) - ([2f1758f](https://github.com/noirbizarre/over/commit/2f1758f49c96bb4af7eb8dc0edf85d83d04aa676))
- **adr** Record that duplicate files are rejected (ADR-008) - ([bf3c803](https://github.com/noirbizarre/over/commit/bf3c8034f07db70238b9c8297642b5a69d124c2e))
- **adr** Link ADR-040 and ADR-041 to the amendment in ADR-042 - ([0dceb91](https://github.com/noirbizarre/over/commit/0dceb913352126bb47f1c93c1465bb56ee021846))
- **adr** Note the decisions that later changes replaced - ([ffd103f](https://github.com/noirbizarre/over/commit/ffd103f9f31c767269e3fef9a113f97df97d3bac))
- **adr** Mark amended records and list ADR-038 in the navigation - ([96df3e4](https://github.com/noirbizarre/over/commit/96df3e4b983a6ad1b30addb316aa27c9936780fb))
- **architecture** Say that init also installs the filters - ([91e4411](https://github.com/noirbizarre/over/commit/91e44118748cd5a2510b74581ec5fb728c2b0eb5))
- **architecture** Say that sync blocks on unstaged target edits - ([57485e9](https://github.com/noirbizarre/over/commit/57485e95c09f8d07a91061e5cb295a8bcd7612f3))
- **cli** List over setup among the commands - ([8e81b9c](https://github.com/noirbizarre/over/commit/8e81b9cdf6ab7d8276044cf6bebd84a42111aeac))
- **cli** Say that status --all selects applied overlays - ([3910643](https://github.com/noirbizarre/over/commit/39106431d149a799218686023a05def9c251ff50))
- **cli** Add missing argument help, unify placeholders and regenerate usage blocks - ([8984f1a](https://github.com/noirbizarre/over/commit/8984f1a9018e4fbcb8a777ae70d8e2b0dec794e3))
- **cli** Word the --sudo help of status and git status like the others - ([61bcdb5](https://github.com/noirbizarre/over/commit/61bcdb5733c7f514d1e43eee02bb88944cbe0175))
- **cli** List the commands that ignore a recorded target root - ([4bef437](https://github.com/noirbizarre/over/commit/4bef437d149c0b5a8b3528bdca5a6ec72849dc80))
- **cli** Describe the host branch and staged view in help, errors and comments - ([34acd44](https://github.com/noirbizarre/over/commit/34acd4415be90e5a500b48c525a54cbc5cd34d6d))
- **commit** Say that every worktree counts for the host branch check - ([7f2bcf4](https://github.com/noirbizarre/over/commit/7f2bcf470451a24290166059afbc085355f71601))
- **commit** Say which branch keeps the unsuffixed host branch - ([0572c4a](https://github.com/noirbizarre/over/commit/0572c4a4a76348f34155600fbfb53008df224440))
- **commit** Replace the --overlay option that does not exist - ([c593bae](https://github.com/noirbizarre/over/commit/c593bae1e9174fb86491ce4e89a9500351c391a9))
- **config** Say that sync.default_to_host also affects over branch - ([ca7b71f](https://github.com/noirbizarre/over/commit/ca7b71fb31c01a7951c3ede2cfecd43eeb94ef11))
- **config** List every assignment a rule can make - ([e2ae45f](https://github.com/noirbizarre/over/commit/e2ae45f4f08a204924100971b3b690d958028489))
- **config** Name every command that the format setting affects - ([773ba49](https://github.com/noirbizarre/over/commit/773ba492d4ce655f822449e45392c880ec6ae3ad))
- **config** Say that apply asks before replacing a remote URL - ([72eefa1](https://github.com/noirbizarre/over/commit/72eefa1cd103817b77fcd3a9d4743fcbe4e91a17))
- **config** Add the branch setting to the overlay field and attribute tables - ([3c43b8d](https://github.com/noirbizarre/over/commit/3c43b8d3160edb1d01caaff156a11c712f818052))
- **config** Say that install covers overlay hooks too - ([fa737f8](https://github.com/noirbizarre/over/commit/fa737f8223ef25ed7b56cb446b16404304388c6f))
- **config** Say that a basename exclude matches at every depth - ([ea5a053](https://github.com/noirbizarre/over/commit/ea5a053a3c30ffba90b5a7234be6dadcedc08608))
- **config** List the objects that reject unknown keys - ([631f9ab](https://github.com/noirbizarre/over/commit/631f9ab5836c5346f937dcd39aaf482f3258f9bc))
- **config** Include mv in the selection table - ([7c2c851](https://github.com/noirbizarre/over/commit/7c2c85143054a98031a8b12d08ef14e43a404ffa))
- **config** Describe how apply converts deployed symlinks to a checkout - ([62de018](https://github.com/noirbizarre/over/commit/62de018ff0d044a51dbca746178b4732dff27d65))
- **config** List post-install among the root-only hooks in the schema - ([7adce75](https://github.com/noirbizarre/over/commit/7adce757207af52aa1735da409485469411d235d))
- **config** Correct the schema note on a Git destination named url - ([4f562aa](https://github.com/noirbizarre/over/commit/4f562aa7fd678cb843ad9dde1c4ad42352913f50))
- **crypt** List the current encryption metadata paths - ([dafad2a](https://github.com/noirbizarre/over/commit/dafad2a6b3e3536ab80a40723b0d1f93ffd69a9f))
- **crypt** List the diff helper and the --log-file option - ([7662d74](https://github.com/noirbizarre/over/commit/7662d74eece39bfad85b31c239aab9c9f6d3e532))
- **crypt** Limit the no-reauthentication promise to a plain over unlock - ([43b1f78](https://github.com/noirbizarre/over/commit/43b1f78dddc1e7046dbb7e41e523d64ab9a7de84))
- **crypt** Drop the outdated Age version number - ([5d61f02](https://github.com/noirbizarre/over/commit/5d61f02eb0934eecc8127e87cf958fed10a52049))
- **crypt** List the commands that accept --target - ([612c368](https://github.com/noirbizarre/over/commit/612c3681a3ea26ed36b284e0f79b45861ebb6b06))
- **crypt** Describe require_protected with its own docstring - ([038776b](https://github.com/noirbizarre/over/commit/038776bcbcb3b7f4c84b7afe00bf8d99a4b862f3))
- **crypt** Say that user list only shows keys with --json - ([cfaf997](https://github.com/noirbizarre/over/commit/cfaf99732bc4128217de2f0cbd5e444df46a719a))
- **demo** Finish the note on the tools mise does not install - ([148e6dd](https://github.com/noirbizarre/over/commit/148e6dd9c64a6ebf36eb3c5cf8b493c4512e9f7f))
- **demo** Show a local edit being committed ([#530](https://github.com/noirbizarre/over/issues/530)) - ([21c7708](https://github.com/noirbizarre/over/commit/21c77080e6d6a5652319291a8db4bc9dfa468201))
- **diff** Say when one header names several overlays - ([2ac9bca](https://github.com/noirbizarre/over/commit/2ac9bca6e586a02570126b43bce701ab6802cf6e))
- **diff** Describe the header for several overlays - ([484b2af](https://github.com/noirbizarre/over/commit/484b2af48b38d26266ce063f5d7e2374789437d4))
- **diff** Say when the comparison header is printed - ([b311912](https://github.com/noirbizarre/over/commit/b311912800f4a7511d7ac5f3ef5941f4999015d7))
- **doctor** Describe conditional context rows and the missing Git warning - ([506a3bf](https://github.com/noirbizarre/over/commit/506a3bf7931e0fe2a22acf1f044b5d16ed0bd898))
- **doctor** List only the checkout states that are reported - ([015a5fc](https://github.com/noirbizarre/over/commit/015a5fce69c058c1876fd9a06805c73a3c50df34))
- **git** List status among the commands with a picker - ([5ac52ad](https://github.com/noirbizarre/over/commit/5ac52ad0e098a7bbe36018ea6490a02af3e6d4fa))
- **git** Say that git status infers an unassociated overlay - ([2713408](https://github.com/noirbizarre/over/commit/27134088afb2a4d91044bc8fc2b19d4374464c8f))
- **git** Describe how apply and sync settle a remote URL that differs - ([d524e48](https://github.com/noirbizarre/over/commit/d524e48fd9d31fd0b478b00d48070f82260447fa))
- **hooks** Say that overlay is null with several selected roots - ([76d04f0](https://github.com/noirbizarre/over/commit/76d04f093308e4929fba7e92ab862155f06dc31f))
- **lint** Add the missing checks and fix the example output - ([d6ea248](https://github.com/noirbizarre/over/commit/d6ea2486166b56daf1ce90b432d1f1e579744479))
- **lint** List the declaration checks and explain duplicate descriptors - ([e3ef458](https://github.com/noirbizarre/over/commit/e3ef458e97500da11063042a54f879ae14b1065c))
- **lint** Show the current markers and both forms of the file field - ([ca31e28](https://github.com/noirbizarre/over/commit/ca31e289fad72db14e32016d7dac4c8259541abb))
- **lint** Say that the summary goes to stdout - ([4e3109b](https://github.com/noirbizarre/over/commit/4e3109bdf0ba30f78aaf246168da50ecdccef183))
- **log** Name the color of the short SHA - ([6e017bd](https://github.com/noirbizarre/over/commit/6e017bdf2f8f1d3afaa0bf98f903529549e182af))
- **mise** Stop claiming that the ci task runs everything CI runs - ([232f82b](https://github.com/noirbizarre/over/commit/232f82b0f73740572a6023dd1ac8d3cebda016d5))
- **mount** Document that exporting properties needs an origin remote - ([d3ddbf5](https://github.com/noirbizarre/over/commit/d3ddbf5df5a4dbe6933385e5a661717e7c53ae84))
- **mount** Name the format of a new descriptor - ([4b0e27f](https://github.com/noirbizarre/over/commit/4b0e27f194ee41d3f4735b38e07e2914eec7312d))
- **mv** Include the closing help text - ([abb40a5](https://github.com/noirbizarre/over/commit/abb40a5bf4b57324d1c2946c4833082e5cb4ff6d))
- **new** Correct the comment about a second descriptor - ([611ef09](https://github.com/noirbizarre/over/commit/611ef092030f8505d2d201cc71e972c9e1fb8a2d))
- **new** Explain why a second descriptor is refused - ([f0b37c8](https://github.com/noirbizarre/over/commit/f0b37c8d17d2ba77b5a52f7f426a199f86f118dc))
- **overlay** Say that name and root keys are ignored silently - ([801eb29](https://github.com/noirbizarre/over/commit/801eb29c4bc8c79268f29c35f12e4a4d95cc7977))
- **release** Document the AUR and Homebrew publication - ([adc593a](https://github.com/noirbizarre/over/commit/adc593ab07418938398973b5119f2c7600947fa3))
- **restore** Recover a staged deletion from the last commit, not from HEAD - ([b057439](https://github.com/noirbizarre/over/commit/b057439acc9f65291d54dc1986ce8b04111cc45b))
- **safety** Correct the --sudo scope, a typo and where checkout staging lives - ([351f6e7](https://github.com/noirbizarre/over/commit/351f6e74ebe99c7686f0f2f3b45815e7f123be2d))
- **safety** Say that a plain sync integrates the host branch - ([ac5f3d6](https://github.com/noirbizarre/over/commit/ac5f3d6144e28b6955eb74f708d2feac57563939))
- **schema** Describe permissions objects and the hosts branch may select - ([8057b4a](https://github.com/noirbizarre/over/commit/8057b4a31809c98b6a4d9e977fd6e9451e9389e7))
- **selection** Add git config and git status to the fallback tables - ([8132cb0](https://github.com/noirbizarre/over/commit/8132cb07b2cd88899239eca75676f0e3fa1ffd0e))
- **show** List the --sudo option - ([1a7b8c3](https://github.com/noirbizarre/over/commit/1a7b8c30f8b8b69d288160cb871515d5d534e113))
- **status** Say that --read-only belongs to over apply - ([aaafce4](https://github.com/noirbizarre/over/commit/aaafce4eb62f53a10e5b5e467767952dfb42d4e8))
- **status** Say that a skipped conflict leaves the checkout unfinished - ([bda8762](https://github.com/noirbizarre/over/commit/bda87625a1ec011b18bcb577bef3414beafb042b))
- **status** Describe the Diverged state, markers and default fields - ([14d471b](https://github.com/noirbizarre/over/commit/14d471b818ec3cd7348501c03c7195e5ca0c978c))
- **switch** List the refusals of --create and the status of a partial switch - ([fe3e564](https://github.com/noirbizarre/over/commit/fe3e564a392882caf4c48d0b0a29d008be34e902))
- **sync** Match the printed summary lines, symbols and blocked message - ([b9266e1](https://github.com/noirbizarre/over/commit/b9266e1d8297a576d85ba94f4e006b7a74ff1424))
- **sync** Update the --push-only help - ([089a5a3](https://github.com/noirbizarre/over/commit/089a5a3545478831ba6ee8dca6ddea3110f4a8c5))
- **templates** Include sync hooks in the root hook context - ([23b6556](https://github.com/noirbizarre/over/commit/23b65562df45ba354b4802d2aecf37d50eaef556))
- **unapply** Describe the removal of blocks, hard links and decrypted files - ([7fc8464](https://github.com/noirbizarre/over/commit/7fc84646b71b37b378dd6ad3146ccfe0bf0b5c75))
- **unapply** Document the failure status and name both kinds of retained lines - ([3c62f4b](https://github.com/noirbizarre/over/commit/3c62f4b7d6f404634b13eeef9c2917b188c72d49))
- **unapply** Say that nothing to remove needs no confirmation - ([5bcdbb6](https://github.com/noirbizarre/over/commit/5bcdbb6058b2457f61f60d5cd5f088618a13e271))
- **usage** Commit only the staged changes in the getting started example - ([5c64437](https://github.com/noirbizarre/over/commit/5c64437d3adef2fb19af755386d4283dd0118c81))
- **user** Say that the only recovery key cannot be revoked - ([5ed1bdc](https://github.com/noirbizarre/over/commit/5ed1bdcf09e1c46910f9a76effd4013326f8220f))
- **user** Say that adding a user tries to unlock first - ([37d0fc8](https://github.com/noirbizarre/over/commit/37d0fc84a8eb64acbc623612fcfea56545935aea))
- Stop describing a materializer registry that no longer exists - ([1fa0677](https://github.com/noirbizarre/over/commit/1fa0677dff438adffa9f3c0f13b2366646a30384))
- Give the two pages titled Getting started distinct names - ([d0ec8c4](https://github.com/noirbizarre/over/commit/d0ec8c431aeb8c9863b602fdf854d62f78907f46))
- Correct comments about --sudo and doctor findings - ([52dd351](https://github.com/noirbizarre/over/commit/52dd3512a396609f8fb6d83937efeeac2dfe2d0a))
- List the recorded root in the target priority - ([fd6bbcb](https://github.com/noirbizarre/over/commit/fd6bbcba25ff3e347eef172e666799f23ba219fb))
- List every object that rejects unknown fields - ([cce2e56](https://github.com/noirbizarre/over/commit/cce2e56d6bcdfb8e8bc3ebe8d0995690ae45b675))
- Describe checkout staging for tracked branches - ([34a1395](https://github.com/noirbizarre/over/commit/34a139592a85da2e850e4c0051ad4f1bc336a25a))
- Say that checkout staging lives in the checkout index - ([aceccf5](https://github.com/noirbizarre/over/commit/aceccf5f1132b46c0261569c321d418aef783d84))
- Describe the branch an overlay tracks wherever HEAD was named - ([a4a8bfb](https://github.com/noirbizarre/over/commit/a4a8bfb5c3fb85b67c0b032fa0f88cd9a63590e1))
- List test_support in the source layout - ([cd24340](https://github.com/noirbizarre/over/commit/cd243402e7fd892fc5ab0be8abc137e63433a82e))
- Name the release step that stages the archives - ([822b238](https://github.com/noirbizarre/over/commit/822b23892c2c7911dba902036a521929c18165a3))
- Say which Clippy lints are denied - ([e2f0580](https://github.com/noirbizarre/over/commit/e2f058078ebfea6259b33ba72369469b006e0527))
- Drop references to the removed default overlay - ([6a4c2fc](https://github.com/noirbizarre/over/commit/6a4c2fc439827cb94ed3c5f92507c2d49edfafcb))
- Correct comments naming code that no longer exists - ([e763d50](https://github.com/noirbizarre/over/commit/e763d50d181e8d3e39145ac431f176b0dd9aaa18))
- Add an architecture section with diagrams ([#528](https://github.com/noirbizarre/over/issues/528)) - ([bbfa057](https://github.com/noirbizarre/over/commit/bbfa0575afbbcd23b29ce700aad3240752e8f3f1))
- Correct the target root, hook, selection and reference pages - ([48a7232](https://github.com/noirbizarre/over/commit/48a72328ef2cbfed7cd5592567a28b82fbeee3c1))
- Describe whole-overlay restore and commits on the host branch - ([68eadbd](https://github.com/noirbizarre/over/commit/68eadbde66d42b7e8c6b875db6f2818b141b50be))

### 🧪 Tests

- **cli** Remove command tests the binary tests already cover - ([94d80a3](https://github.com/noirbizarre/over/commit/94d80a3e4308afcb7e55576dd644fab6934025d6))
- **desired** Share the overlay setup and entry lookup - ([7c0630a](https://github.com/noirbizarre/over/commit/7c0630a5e9a36ba902bddf9ce6cc271affb2a3ca))
- **git** Check target root resolution without the mount prompt - ([cf351dd](https://github.com/noirbizarre/over/commit/cf351dd16b6041c42b1e428588c6deac3837a96f))
- **switch** Cover the host branch refusal and source-staged changes - ([4f8e54e](https://github.com/noirbizarre/over/commit/4f8e54e21c7c105ad0ffd470da9a78eecac5b65d))
- **sync** Do not inherit the caller's GIT_EDITOR - ([4df957c](https://github.com/noirbizarre/over/commit/4df957c90c0e9b038553be12264cd960e7549a69))
- Stop naming removed settings in test names and comments - ([90952e6](https://github.com/noirbizarre/over/commit/90952e626bfe6fe17710e9df3b3ae199a34edc00))
- Check ~ expansion on Unix only - ([af64833](https://github.com/noirbizarre/over/commit/af64833c7b8b8c23137a13790a5ec99bceeee5f8))
- Move the isolated-process helper out of the CLI module - ([7cdec04](https://github.com/noirbizarre/over/commit/7cdec04c459cf8212d9a61131073741d20b2bbbf))
- Turn repeated cases into rstest tables - ([fd5e3ca](https://github.com/noirbizarre/over/commit/fd5e3cae1839b6be11063dccd4e9ceca01f070ed))
- Share the successful command assertion - ([355c161](https://github.com/noirbizarre/over/commit/355c161eec14ee94ca1abd8a3e8f6e4f75c4e993))
- Default the unrelated fields of Git repository fixtures - ([9db8bea](https://github.com/noirbizarre/over/commit/9db8bea5bb432d6a6bf255c3968df5fa9cbec226))
- Share the repository and XDG state fixtures - ([4263bdd](https://github.com/noirbizarre/over/commit/4263bdd2ba93cc0fb3759dcc0e0e768aca6cb27b))
- Make two assertions able to fail - ([512fd89](https://github.com/noirbizarre/over/commit/512fd899be8e293fe22e813920d7e5041b2f7bac))

### 🎨 Style

- **branch** Show branch names as branches - ([9efc412](https://github.com/noirbizarre/over/commit/9efc412500fea66231a7dfa5ceb89138639dd0cd))
- **cli** Stop marking a success as a warning and a warning as an error - ([cc6aab1](https://github.com/noirbizarre/over/commit/cc6aab18965513bb6f14e80820057f9a42ca69fc))
- **cli** Style overlay names in diff and sync warnings - ([f1366c9](https://github.com/noirbizarre/over/commit/f1366c9878b771057123b0cf6b91067b3b05826f))
- **secret** Borrow the secret name when listing it - ([cb7cd2c](https://github.com/noirbizarre/over/commit/cb7cd2cba296e07a8a0e8a438b22a0c06a76e8de))

### 🏗️ Build

- **deps** Bump the rust-dependencies group with 3 updates ([#534](https://github.com/noirbizarre/over/issues/534)) - ([8f7a6b6](https://github.com/noirbizarre/over/commit/8f7a6b6546d16f4a36f04f12c85221760c73780c))
- **deps** Bump jsonschema from 0.66.1 to 0.67.0 ([#535](https://github.com/noirbizarre/over/issues/535)) - ([1a53fc4](https://github.com/noirbizarre/over/commit/1a53fc48786917e5b2371b3bcf54b7ed88ec5f30))

### 🔧 CI

- Correct who publishes the rolling release - ([036e23e](https://github.com/noirbizarre/over/commit/036e23e0d2155ebc5373270623403c708169b873))

### 🧹 Chores

- **mise** Remove the unused insta snapshot task - ([616e307](https://github.com/noirbizarre/over/commit/616e3079f9e32c9d9955b8e06ea31cdc93f32938))
- Remove the uncompiled templating stub - ([a465df4](https://github.com/noirbizarre/over/commit/a465df4c028a523e03f81b9511d3818841625034))

## [0.17.1](https://github.com/noirbizarre/over/compare/0.17.0..0.17.1) - 2026-12-25

### 🐛 Bug Fixes

- **add** Keep virtual checkout staging out of the source index ([#523](https://github.com/noirbizarre/over/issues/523)) - ([489971d](https://github.com/noirbizarre/over/commit/489971d75fe0a2d604949cc3f531f61b9befc1cb))
- **add** Show --patch changes the way git add -p does ([#520](https://github.com/noirbizarre/over/issues/520)) - ([80e0e96](https://github.com/noirbizarre/over/commit/80e0e966cdae219780a7ea5d1e73f9fa4c40ae94))
- **add** Infer the overlay from context and allow --patch without files ([#518](https://github.com/noirbizarre/over/issues/518)) - ([c85460c](https://github.com/noirbizarre/over/commit/c85460ca2b1ae3293d06b5dcf15cfaedeeaed073))
- **selection** Only use sudo to infer an overlay when --sudo is given ([#522](https://github.com/noirbizarre/over/issues/522)) - ([8eb25f5](https://github.com/noirbizarre/over/commit/8eb25f5a581952a4709b3f2823900ae1b5d7dc8b))
- **selection** Never match a target from the source repository ([#521](https://github.com/noirbizarre/over/issues/521)) - ([9117455](https://github.com/noirbizarre/over/commit/91174558f00c1de850c7d168df7882ef4e7459f8))

## [0.17.0](https://github.com/noirbizarre/over/compare/0.16.1..0.17.0) - 2026-12-21

### 💫 Features

- **commit**  🚨 **breaking** Accept overlay names and files as operands, drop --overlay and --target ([#516](https://github.com/noirbizarre/over/issues/516)) - ([000f1f8](https://github.com/noirbizarre/over/commit/000f1f812df15ca6c01d78bf07fa1c7e9607e0a2))
- **sync** Add pre-sync and post-sync hooks ([#517](https://github.com/noirbizarre/over/issues/517)) - ([72ac782](https://github.com/noirbizarre/over/commit/72ac782d6d54b0a7ab9d4fda041be541c46f4a57))

### 🐛 Bug Fixes

- **commit** Record operands from several overlays in one commit ([#513](https://github.com/noirbizarre/over/issues/513)) - ([2c32929](https://github.com/noirbizarre/over/commit/2c32929d615c2e2983c3544bdec0d1c5d56c47ae))
- **diff** Name checkout files by their target path in diff headers ([#512](https://github.com/noirbizarre/over/issues/512)) - ([06521bf](https://github.com/noirbizarre/over/commit/06521bf889cf2c21c300897b4402817d96fc7840))
- **sync** Name conflicting checkout files and merge them with --merge and --mergetool ([#515](https://github.com/noirbizarre/over/issues/515)) - ([35dcf64](https://github.com/noirbizarre/over/commit/35dcf64709e65539b550bc82210d62a921db8da6))
- **sync** Sync several overlays in one run ([#514](https://github.com/noirbizarre/over/issues/514)) - ([bbdc7e8](https://github.com/noirbizarre/over/commit/bbdc7e81d4f69582f6e3929f0859b031c0a7bb7a))

### 🏗️ Build

- **deps** Bump the rust-dependencies group with 6 updates ([#509](https://github.com/noirbizarre/over/issues/509)) - ([b9a84a0](https://github.com/noirbizarre/over/commit/b9a84a075db7ce5da3320744d53694e67999ab7e))
- **deps** Bump jsonschema from 0.65.0 to 0.66.1 ([#510](https://github.com/noirbizarre/over/issues/510)) - ([8844d9b](https://github.com/noirbizarre/over/commit/8844d9b8fa29a78e40b466addb4363dc256829f6))

## [0.16.1](https://github.com/noirbizarre/over/compare/0.16.0..0.16.1) - 2026-12-19

### 🐛 Bug Fixes

- **crypt** Resolve Git filter commands through PATH ([#507](https://github.com/noirbizarre/over/issues/507)) - ([13ff010](https://github.com/noirbizarre/over/commit/13ff01004ab4444a60261b5cabd9180bef140136))
- **sync** Use the host overlay when the working directory matches several overlays ([#506](https://github.com/noirbizarre/over/issues/506)) - ([85fd29e](https://github.com/noirbizarre/over/commit/85fd29e43c521c2bbef8e1aa3e8158238c6cae23))

## [0.16.0](https://github.com/noirbizarre/over/compare/0.15.6..0.16.0) - 2026-12-17

### 💫 Features

- **mv** Move checkout files and stage the rename ([#502](https://github.com/noirbizarre/over/issues/502)) - ([149ffa4](https://github.com/noirbizarre/over/commit/149ffa4a467685daf3eb5a779e475355b1a76785))
- **sync** Follow an overlay renamed in its source repository ([#504](https://github.com/noirbizarre/over/issues/504)) - ([633c6e2](https://github.com/noirbizarre/over/commit/633c6e280b34b0933987f20c5338a554ad9c353e))

## [0.15.6](https://github.com/noirbizarre/over/compare/0.15.5..0.15.6) - 2026-12-14

### 🐛 Bug Fixes

- **git** Accept a URL string for remotes ([#499](https://github.com/noirbizarre/over/issues/499)) - ([9077159](https://github.com/noirbizarre/over/commit/90771597c23855f6e4ff47b11b8ee138f376dbee))

### 🎨 Style

- **status** Show source and staging state in one label ([#500](https://github.com/noirbizarre/over/issues/500)) - ([8641071](https://github.com/noirbizarre/over/commit/8641071a440f3f9f84a3f39d88e23e1c235b5e1b))

## [0.15.5](https://github.com/noirbizarre/over/compare/0.15.4..0.15.5) - 2026-12-14

### 🐛 Bug Fixes

- **checkout** Ask what to do with files inside a repository the overlay does not declare ([#496](https://github.com/noirbizarre/over/issues/496)) - ([3bd7801](https://github.com/noirbizarre/over/commit/3bd78012303873fffac4db81c95f60e8fe341c11))
- **git** Ask before replacing a remote URL that differs from the overlay ([#498](https://github.com/noirbizarre/over/issues/498)) - ([f52fddc](https://github.com/noirbizarre/over/commit/f52fddc4e2c8eff4a64dc834d5beca584e2f8181))
- **status** Report files tracked by Git and managed by over as a conflict ([#497](https://github.com/noirbizarre/over/issues/497)) - ([ab1fb04](https://github.com/noirbizarre/over/commit/ab1fb04d4ab251acdb719061e078d3313970aa36))
- **ui** Color paths in the overwrite prompt like other paths ([#494](https://github.com/noirbizarre/over/issues/494)) - ([ed92465](https://github.com/noirbizarre/over/commit/ed92465255528562cdb7276b08aeb79dc1a54d6b))

## [0.15.4](https://github.com/noirbizarre/over/compare/0.15.3..0.15.4) - 2026-12-14

### 🐛 Bug Fixes

- **checkout** Apply overlay files at the root of a declared worktree repository ([#491](https://github.com/noirbizarre/over/issues/491)) - ([163cd2e](https://github.com/noirbizarre/over/commit/163cd2e2e5c31a28b3d779897da9758d6b6ece8e))
- **cli** Record the command, debug events and errors in the --log-file ([#492](https://github.com/noirbizarre/over/issues/492)) - ([758e4fb](https://github.com/noirbizarre/over/commit/758e4fbb70b09879322dfdea750ad0cbc932b5d0))

## [0.15.3](https://github.com/noirbizarre/over/compare/0.15.2..0.15.3) - 2026-12-13

### 🐛 Bug Fixes

- **restore** List the files to restore before asking for approval ([#489](https://github.com/noirbizarre/over/issues/489)) - ([a4187a2](https://github.com/noirbizarre/over/commit/a4187a2fc664ae484eb2f70c02a7b690578a2ce9))

### 🏗️ Build

- **deps** Bump walkdir from 2.5.1 to 3.1.0 ([#487](https://github.com/noirbizarre/over/issues/487)) - ([bfd2a3b](https://github.com/noirbizarre/over/commit/bfd2a3b9b049a25386dbf48b6effa91d1882cb1c))
- **deps** Bump the rust-dependencies group with 7 updates ([#485](https://github.com/noirbizarre/over/issues/485)) - ([132b129](https://github.com/noirbizarre/over/commit/132b1295182f97ff67a3fe409dbb41c34c69895a))
- **deps** Bump jsonschema from 0.64.1 to 0.65.0 ([#486](https://github.com/noirbizarre/over/issues/486)) - ([7075aa8](https://github.com/noirbizarre/over/commit/7075aa86332bdc6ecb38f8491a523dbb275a906d))
- **deps** Bump noyalib from 0.0.64 to 0.0.65 ([#488](https://github.com/noirbizarre/over/issues/488)) - ([19da9ec](https://github.com/noirbizarre/over/commit/19da9ec451187d3ad5f09b26f96c8c27570c905f))

## [0.15.2](https://github.com/noirbizarre/over/compare/0.15.1..0.15.2) - 2026-12-13

### 🐛 Bug Fixes

- **doctor** Report findings only on the overlay that owns them ([#482](https://github.com/noirbizarre/over/issues/482)) - ([b7f04fa](https://github.com/noirbizarre/over/commit/b7f04fa529dd699137c0cc6ce388fdcac81ca9f9))
- **restore** Accept an overlay name and ask for sudo only when writing ([#484](https://github.com/noirbizarre/over/issues/484)) - ([0e153e2](https://github.com/noirbizarre/over/commit/0e153e203bab0b477cb92a61db5a089f583f7726))

## [0.15.1](https://github.com/noirbizarre/over/compare/0.15.0..0.15.1) - 2026-12-13

### 🐛 Bug Fixes

- **commit** Ask before `--all` replaces unstaged edits in the source repository ([#479](https://github.com/noirbizarre/over/issues/479)) - ([7185d1a](https://github.com/noirbizarre/over/commit/7185d1af3c6969719e25555fa811ce942f319af3))
- **crypt** Report a failed home resolution instead of discovering from an empty path - ([971bd1b](https://github.com/noirbizarre/over/commit/971bd1b3fd1809146ea4e90d54415e5efa71eb85))
- **git** Ask what to do when an existing repository has a different layout ([#477](https://github.com/noirbizarre/over/issues/477)) - ([491d764](https://github.com/noirbizarre/over/commit/491d76454c0c5910afe3a891e71a5a5ff7d856af))
- **status** Ignore an empty NO_COLOR like every other command - ([8feee89](https://github.com/noirbizarre/over/commit/8feee8932648d53969e9fb21374c29f012b745ff))
- Resolve consistency review findings ([#480](https://github.com/noirbizarre/over/issues/480)) - ([a5ebe31](https://github.com/noirbizarre/over/commit/a5ebe313fb77ce815f110e3560e6753755fda2f0))
- Name the path in filesystem errors - ([d40cde9](https://github.com/noirbizarre/over/commit/d40cde9beb29c570016c20f679daa8ff3cef9a67))

### 🔨 Refactor

- **ui** Make info and warn best-effort ([#481](https://github.com/noirbizarre/over/issues/481)) - ([f63d659](https://github.com/noirbizarre/over/commit/f63d65927345b9fd6bf71aa0193e962c626ae982))

### 📚 Documentation

- **secret** Document OVER_SECRET as the legacy Age passphrase - ([283e067](https://github.com/noirbizarre/over/commit/283e067f670711dcd930e3bb524ad5bbd59e8917))
- **user** Show every key option in the crypt synopsis and align the add help block - ([d451ad4](https://github.com/noirbizarre/over/commit/d451ad4b5111c3bcdc48e9f9cebc0f1cccebbe53))
- Align ADR link, hook lifecycle, build command and mise task wording - ([48768c3](https://github.com/noirbizarre/over/commit/48768c33a12696e536fbe45d1ea775205e51a105))

## [0.15.0](https://github.com/noirbizarre/over/compare/0.14.1..0.15.0) - 2026-12-12

### 💫 Features

- **add** Ask which nested repositories to track and which of their files to add - ([f140f1e](https://github.com/noirbizarre/over/commit/f140f1ee85783e8539ff056eaa0a3955d229d162))
- **checkout** Choose a new base when a virtual checkout's base commit is gone ([#469](https://github.com/noirbizarre/over/issues/469)) - ([27f23c7](https://github.com/noirbizarre/over/commit/27f23c751d492bdac7442030ed4470e4007cb90d))

### 🐛 Bug Fixes

- **add** Match repository paths in the caller's path form and fix Windows test paths - ([ee9b124](https://github.com/noirbizarre/over/commit/ee9b124b358ddfd69f61624e4232a2375dea8492))
- **checkout** Read only tracked paths and ask about nested repositories in `over add` ([#473](https://github.com/noirbizarre/over/issues/473)) - ([00a5044](https://github.com/noirbizarre/over/commit/00a50444b52ef20786ddd882002930f60f61a38d))
- **checkout** Read only tracked paths and list new files only in `over add` - ([1e1eacb](https://github.com/noirbizarre/over/commit/1e1eacb6e932785ad7743b14491ffa0f1db720d5))
- **commit** Stop listing the checkout and add `--all` to commit modified tracked files ([#474](https://github.com/noirbizarre/over/issues/474)) - ([41268b8](https://github.com/noirbizarre/over/commit/41268b8f4bb9777ccbd1937cdc4062a6cb814d1a))
- **git** Report each failed clone once with its cause and keep clone progress aligned ([#470](https://github.com/noirbizarre/over/issues/470)) - ([3b562eb](https://github.com/noirbizarre/over/commit/3b562ebb6d70a5415d87a972b8e0748be654ea67))
- **log** Color the commit hash, references and conventional commit type and scope ([#475](https://github.com/noirbizarre/over/issues/475)) - ([9192f2b](https://github.com/noirbizarre/over/commit/9192f2b1123da559340197f8b352d3bf1f1f0de7))
- **sync** Name the overlay on each outcome and drop the duplicate closing error ([#476](https://github.com/noirbizarre/over/issues/476)) - ([8428053](https://github.com/noirbizarre/over/commit/8428053e840aa18c707733645fe6644ee138aa82))

### 🔨 Refactor

- Fix documentation and code consistency findings ([#472](https://github.com/noirbizarre/over/issues/472)) - ([44388e3](https://github.com/noirbizarre/over/commit/44388e380833b2ab00db2d6e4e337541b262a69b))
- Refer to std::fs through the fs module - ([897d79e](https://github.com/noirbizarre/over/commit/897d79e3110c04df419169490baae61e4bd2b11c))
- Call tokio::task::spawn_blocking by its full path - ([5906743](https://github.com/noirbizarre/over/commit/59067432f34b6afac304ceb10cf432d752d75461))

### 📚 Documentation

- **cli** Add help text to undocumented flags - ([b47bd80](https://github.com/noirbizarre/over/commit/b47bd80037a6371f79d8c3a0970f8bac3411700c))
- Match clap's env format in command help blocks - ([e696c47](https://github.com/noirbizarre/over/commit/e696c475720906c3b6a0d591cdfdd1814debca91))
- Align ADR status wording with partial supersession - ([75031b3](https://github.com/noirbizarre/over/commit/75031b38b0662eb42700611e99752c3ff1cc4a9e))
- Mark ADR 019 naming and command selection as superseded by ADR 032 - ([74731d4](https://github.com/noirbizarre/over/commit/74731d46515ad657ee89b126b345c71e672e7b37))
- Use mise run test in CONTRIBUTING - ([495c3cf](https://github.com/noirbizarre/over/commit/495c3cfb2be5217748a26e269d1c62abd538e6cb))
- Add ADR 034 to the navigation - ([7dc5a8e](https://github.com/noirbizarre/over/commit/7dc5a8ea18ecec12461c97677c68dde8ff690208))

### 🎨 Style

- **cli** Use clap's #[arg] and #[command] attributes throughout - ([bf8426c](https://github.com/noirbizarre/over/commit/bf8426c43e58e9d7ec58635354d2dc93a3126821))

## [0.14.1](https://github.com/noirbizarre/over/compare/0.14.0..0.14.1) - 2026-12-10

### 🐛 Bug Fixes

- **diff** Skip headers for comparisons with no changes ([#464](https://github.com/noirbizarre/over/issues/464)) - ([6f601b2](https://github.com/noirbizarre/over/commit/6f601b2095cbb5c53bece6bd6271069ba489a979))
- **doctor** Report only overlays that are applied or should be applied ([#466](https://github.com/noirbizarre/over/issues/466)) - ([f55734f](https://github.com/noirbizarre/over/commit/f55734fc0360f17bd8cdf6b656e5afd2cdbae2c1))
- **test** Fix the Windows test failure and platform-specific warnings ([#467](https://github.com/noirbizarre/over/issues/467)) - ([c034df2](https://github.com/noirbizarre/over/commit/c034df2ef2dcffd6d510e01ff58b64df9d6b8a2c))

### ⚡ Performance

- Inspect only applied overlays in `doctor` and `status` using a cached list ([#468](https://github.com/noirbizarre/over/issues/468)) - ([30760a9](https://github.com/noirbizarre/over/commit/30760a9b20e3bb4e2da4cf57ef2fc2ea839e123a))

## [0.14.0](https://github.com/noirbizarre/over/compare/0.13.0..0.14.0) - 2026-12-10

### 💫 Features

- **doctor**  🚨 **breaking** Check every overlay and take no overlay name - ([45a1a1c](https://github.com/noirbizarre/over/commit/45a1a1c6da52adbad3477a34f70c7442cdfe48a7))

### 🐛 Bug Fixes

- **add** Add files to an overlay whose checkout is not applied ([#460](https://github.com/noirbizarre/over/issues/460)) - ([064cce8](https://github.com/noirbizarre/over/commit/064cce8961c30c317de0c2a119f05524757a9398))
- **doctor** Add a context header, drop the overlay name and speed up lint and doctor ([#459](https://github.com/noirbizarre/over/issues/459)) - ([c725bf6](https://github.com/noirbizarre/over/commit/c725bf6ea7c99ed9e8d6199811327b3ecbd28da2))
- **doctor** Print a context header and stop repeating the summary as an error - ([e08473a](https://github.com/noirbizarre/over/commit/e08473a43dd7e80839c91ac0126bd3611fa1bd4b))
- **status** Highlight commands instead of quoting them ([#457](https://github.com/noirbizarre/over/issues/457)) - ([a13a932](https://github.com/noirbizarre/over/commit/a13a932d7c6714bd9d5d26ffbaefcabc0f19dc7f))
- Clarify conflict diff previews ([#458](https://github.com/noirbizarre/over/issues/458)) - ([f90fe36](https://github.com/noirbizarre/over/commit/f90fe3684de294aff3b80f24e2330e69fc21ffd9))
- Overwrite protected checkout symlinks ([#455](https://github.com/noirbizarre/over/issues/455)) - ([ab53b64](https://github.com/noirbizarre/over/commit/ab53b641ca61b44f1103cd0b4d667181f2b8ae73))

### ⚡ Performance

- **add** Remember path resolutions while inferring the overlay ([#461](https://github.com/noirbizarre/over/issues/461)) - ([faf13b8](https://github.com/noirbizarre/over/commit/faf13b88d578cda08c9076afad8654551cca04c4))
- Share the captured environment and resolved locations between contexts - ([70f9238](https://github.com/noirbizarre/over/commit/70f92388002ec39876f25b47e22384fa3be08b1e))
- Skip template rendering and context copies for literal targets - ([02e88f5](https://github.com/noirbizarre/over/commit/02e88f53c4ac88323379477ce41ffc0a23603229))
- Read the source index once and reuse ignore answers during lint and doctor - ([734a85e](https://github.com/noirbizarre/over/commit/734a85e2f91dfafd526ecc787e0f5d5a6c10f6f4))
- Reuse path resolutions and checkout state while lint and doctor run - ([d51cd8e](https://github.com/noirbizarre/over/commit/d51cd8ecaddfc94010344118596cdb180ea401fa))

### 🔨 Refactor

- **ui** Answer the colour questions in one place - ([3bd560b](https://github.com/noirbizarre/over/commit/3bd560b1e8bf363cfcda5d6e40415267aeea940d))
- **ui** Build stderr styles and lint hints through ui::style - ([d9480f4](https://github.com/noirbizarre/over/commit/d9480f4f65d60e56047fa97c13dc8414941cd2e4))
- Recover from poisoned locks the same way everywhere - ([7d1ece7](https://github.com/noirbizarre/over/commit/7d1ece7b0db3b608b7dfe20709ee0fa434af148f))
- Spell out the abbreviated variable names in non-test code - ([8e9b134](https://github.com/noirbizarre/over/commit/8e9b134ed1ff4543a755f8556e2d73e6c06b1ccc))
- Say which invariant each unreachable! relies on - ([89122b6](https://github.com/noirbizarre/over/commit/89122b64c79d0423953b00e219b5340d28b14d4e))

### 📚 Documentation

- **adr** Mark ADR-001 as superseded in the index - ([76fadec](https://github.com/noirbizarre/over/commit/76fadec68c803c613ed231575a5d93abe2d6f70c))
- **agents** List every module of src in the layout tree - ([4db9b4c](https://github.com/noirbizarre/over/commit/4db9b4c2d0aff90a7ba6657e3a5fb82a80213925))
- **commands** Show the global --log-file option in the usage blocks - ([f427d2c](https://github.com/noirbizarre/over/commit/f427d2c61b54a6bfe13565b1e9d7151b37710ff2))
- **commands** Match the usage blocks to the CLI help text - ([b802c83](https://github.com/noirbizarre/over/commit/b802c83972e92884a48178b9b78b07f7e91b34f6))
- **contributing** List every mise task in the task table - ([87a1d2a](https://github.com/noirbizarre/over/commit/87a1d2a5103c901bafcfdd1813c18ccae3927f31))
- **demo** Regenerate the demo gif ([#462](https://github.com/noirbizarre/over/issues/462)) - ([177bc54](https://github.com/noirbizarre/over/commit/177bc5403dbca22780adcbef84057c35c825ae85))
- **readme** Group commands like the command reference - ([7e90c7d](https://github.com/noirbizarre/over/commit/7e90c7dbf49a8e100ca2d99824696ef015c93720))
- Fix documentation drift and code inconsistencies found by a consistency review ([#463](https://github.com/noirbizarre/over/issues/463)) - ([1eb8eca](https://github.com/noirbizarre/over/commit/1eb8eca4c7bcf6ea300d3f8312c8850ad417fdfd))
- List over git config with the other over git subcommands - ([4632d7a](https://github.com/noirbizarre/over/commit/4632d7a3ed79f9835eaf09ad77a5f20a3d882292))

### 🧪 Tests

- **overlays** Name the format tests as sentences - ([dcc9181](https://github.com/noirbizarre/over/commit/dcc91814b3466de4e628a88e08057fc578de9384))

## [0.13.0](https://github.com/noirbizarre/over/compare/0.12.0..0.13.0) - 2026-12-09

### 💫 Features

- **cli** Add optional diagnostic log file ([#449](https://github.com/noirbizarre/over/issues/449)) - ([4ecc7c9](https://github.com/noirbizarre/over/commit/4ecc7c9916c1775020bffd8633eeaea13dbd43ad))
- **crypt** Generate post-quantum Age identities by default ([#451](https://github.com/noirbizarre/over/issues/451)) - ([7407723](https://github.com/noirbizarre/over/commit/7407723ef249114a43bc3fa0d34480da11428746))

### 🐛 Bug Fixes

- **add** Defer patch checkout reservations until selection - ([6483eb4](https://github.com/noirbizarre/over/commit/6483eb44a6404f5acb7a9197d546a8c77b48a297))
- **git** Preserve exclusions across linked worktrees ([#454](https://github.com/noirbizarre/over/issues/454)) - ([6a744f1](https://github.com/noirbizarre/over/commit/6a744f1663d9fcb8f11a2ede277a8548002e1024))
- **git** Preserve exclusions across linked worktrees - ([c99b2a5](https://github.com/noirbizarre/over/commit/c99b2a56e9bfaebf5a1ba78316523406a7a79109))
- **status** Support privileged checkout inspection ([#450](https://github.com/noirbizarre/over/issues/450)) - ([1677109](https://github.com/noirbizarre/over/commit/1677109bfa9775cebf659f8c4f87a689edf84a57))
- Preserve checkout ownership when patch staging is cancelled ([#452](https://github.com/noirbizarre/over/issues/452)) - ([9385d72](https://github.com/noirbizarre/over/commit/9385d726401540fd747b7d2c31efa99dc485f357))

### 📚 Documentation

- **commit** Clarify staged and whole-overlay selection - ([0033a56](https://github.com/noirbizarre/over/commit/0033a562fc9df7c823be843a3fa080b9c661efdd))
- **config** Clarify strict git configuration keys - ([daa2037](https://github.com/noirbizarre/over/commit/daa2037161d4c47d45076e5a3cb3f564ebeae6fc))
- **init** Clarify bootstrap hook template rendering - ([d2ddc41](https://github.com/noirbizarre/over/commit/d2ddc41b39fa07cb26eef75b51f854084c395314))

### 🏗️ Build

- **deps** Bump age from 0.12.1 to 0.13.0 ([#442](https://github.com/noirbizarre/over/issues/442)) - ([9b39c87](https://github.com/noirbizarre/over/commit/9b39c87c5b321bf277b30e268b3546564196ab23))
- **deps** Bump windows-sys from 0.61.2 to 0.101.0 ([#444](https://github.com/noirbizarre/over/issues/444)) - ([1a65ead](https://github.com/noirbizarre/over/commit/1a65ead510843749fe3912e3eaaa97054e790e91))
- **deps** Bump jsonschema from 0.63.2 to 0.64.1 ([#443](https://github.com/noirbizarre/over/issues/443)) - ([02731bc](https://github.com/noirbizarre/over/commit/02731bcb5e6d7efe234b3d4ab9fb09181c75a797))

## [0.12.0](https://github.com/noirbizarre/over/compare/0.11.4..0.12.0) - 2026-12-06

### 💫 Features

- Accept multiple overlays and paths in `status` and `diff` ([#431](https://github.com/noirbizarre/over/issues/431)) - ([472b4f7](https://github.com/noirbizarre/over/commit/472b4f76e1e36c46ee8ee16c28a8e54159fa1742))

### 🐛 Bug Fixes

- **apply** Resolve destination symlink conflicts per file ([#439](https://github.com/noirbizarre/over/issues/439)) - ([2e6cc1c](https://github.com/noirbizarre/over/commit/2e6cc1c03f3148139536919d4087492dfb2eed27))
- **cli** Alphabetize help commands ([#434](https://github.com/noirbizarre/over/issues/434)) - ([e24ef7e](https://github.com/noirbizarre/over/commit/e24ef7e5a7eef42421554f569e0caca14ef83136))
- **commit** Summarize changes in message prompts ([#441](https://github.com/noirbizarre/over/issues/441)) - ([cb57b42](https://github.com/noirbizarre/over/commit/cb57b42c51e8127635577fa5395f5abd17a34a74))
- **commit** Show selected files in commit prompt ([#440](https://github.com/noirbizarre/over/issues/440)) - ([9b7e32f](https://github.com/noirbizarre/over/commit/9b7e32f74128913d2b733e3c386cc514527601a4))
- **commit** Commit all changes when an overlay is named ([#438](https://github.com/noirbizarre/over/issues/438)) - ([be6e1de](https://github.com/noirbizarre/over/commit/be6e1debae24722847588241faa5093c817f74a1))
- **diff** Continue displaying changes after overlay errors ([#430](https://github.com/noirbizarre/over/issues/430)) - ([103d9d9](https://github.com/noirbizarre/over/commit/103d9d9fb1c80a8001a98b789b98ebccb28930ca))
- **doctor** Color paths in environment diagnostics ([#433](https://github.com/noirbizarre/over/issues/433)) - ([dc9a88b](https://github.com/noirbizarre/over/commit/dc9a88bdddf8cf8a45dcb2147440539af8d4f255))
- **lint** Clarify diagnostics and format paths ([#435](https://github.com/noirbizarre/over/issues/435)) - ([bc2ffad](https://github.com/noirbizarre/over/commit/bc2ffad2dc052455bc10d95b85706cc9c9b85926))
- **status** Preserve partial results and clarify reconciliation ([#426](https://github.com/noirbizarre/over/issues/426)) - ([d2d3263](https://github.com/noirbizarre/over/commit/d2d326315dd643292d1cd6fa2ceae3d021133cf2))
- **ui** Display conflict choices vertically ([#436](https://github.com/noirbizarre/over/issues/436)) - ([31e79c9](https://github.com/noirbizarre/over/commit/31e79c94f5381dc0fc0c4c5d4aa737f8d4cce1f2))
- **ui** Simplify checkout replacement prompt ([#429](https://github.com/noirbizarre/over/issues/429)) - ([677c229](https://github.com/noirbizarre/over/commit/677c229cad901a9194219ce879621fe27038e9a9))
- **ui** Unify path and overlay presentation ([#428](https://github.com/noirbizarre/over/issues/428)) - ([65492ee](https://github.com/noirbizarre/over/commit/65492ee6e943e276f86241969ecd0e4b9812bdd8))

### 📚 Documentation

- Resolve consistency review findings ([#437](https://github.com/noirbizarre/over/issues/437)) - ([22be9ff](https://github.com/noirbizarre/over/commit/22be9ffa397be07ed287ba708b12c85592b310bb))
- Fix Git reference link - ([d41d4e9](https://github.com/noirbizarre/over/commit/d41d4e9a55116ca52246ba91c9995b2bb10d575c))
- Clarify scoped recovery journals - ([1ebd761](https://github.com/noirbizarre/over/commit/1ebd761f708cfe46d10f1a24ca50d8ac0edd4a46))
- Correct typed value module description - ([bbf8842](https://github.com/noirbizarre/over/commit/bbf8842f98c6c8d611c9df75a3545592f1ab187c))
- Mark path-only templating decision superseded - ([578f855](https://github.com/noirbizarre/over/commit/578f8551a24922bd4db3316064543a11428ebbd8))
- Clarify worktree provisioning defaults - ([4baadaa](https://github.com/noirbizarre/over/commit/4baadaa55dce0b7c8d0065d7f8f56fbaec8da148))
- List Flatpak typed template fields - ([a89fabd](https://github.com/noirbizarre/over/commit/a89fabd5884b14adcf96b33e7151d0f1ceecf613))
- Clarify target inference tie handling - ([8a3c6c6](https://github.com/noirbizarre/over/commit/8a3c6c62692eca9598ae1bd2327dc80dd7f09eec))
- Clarify template context scopes - ([21d6115](https://github.com/noirbizarre/over/commit/21d611530d3e554d2e3e54053f4fd965ca0174bd))
- Clarify no-path commit selection - ([354eab1](https://github.com/noirbizarre/over/commit/354eab136fb298eea36dfa555770dff87446f579))
- Use mise tasks in agent guidance ([#432](https://github.com/noirbizarre/over/issues/432)) - ([02c43d0](https://github.com/noirbizarre/over/commit/02c43d0eeb124a26d8fb8a49a34a8876f9aff6ef))

## [0.11.4](https://github.com/noirbizarre/over/compare/0.11.3..0.11.4) - 2026-12-05

### 🐛 Bug Fixes

- **apply** Prompt before replacing checkout symlinks ([#425](https://github.com/noirbizarre/over/issues/425)) - ([8d7a319](https://github.com/noirbizarre/over/commit/8d7a31909f09031c3bc3589c55d093340381bfe2))
- **apply** Defer sudo until overlay selection ([#423](https://github.com/noirbizarre/over/issues/423)) - ([bbc7f02](https://github.com/noirbizarre/over/commit/bbc7f028301832e538ae7e8ec7fdafe1616307de))

## [0.11.3](https://github.com/noirbizarre/over/compare/0.11.2..0.11.3) - 2026-12-04

### 🐛 Bug Fixes

- **checkout** Migrate legacy file symlinks in shared targets ([#419](https://github.com/noirbizarre/over/issues/419)) - ([fe856e0](https://github.com/noirbizarre/over/commit/fe856e0627fe99038d3252efad252d555f7d6b4b))
- **status** Report checkout obstructions from dependencies ([#421](https://github.com/noirbizarre/over/issues/421)) - ([557af2c](https://github.com/noirbizarre/over/commit/557af2c596f4ad094db8e6b339af3a4bc39ed45c))

## [0.11.2](https://github.com/noirbizarre/over/compare/0.11.1..0.11.2) - 2026-12-04

### 🐛 Bug Fixes

- **checkout** Identify inaccessible paths in lint diagnostics ([#415](https://github.com/noirbizarre/over/issues/415)) - ([4140a75](https://github.com/noirbizarre/over/commit/4140a7568b9d40ac6938b0d69a4ebda136116510))

## [0.11.1](https://github.com/noirbizarre/over/compare/0.11.0..0.11.1) - 2026-12-03

### 🐛 Bug Fixes

- **checkout** Support declared Git worktrees in virtual checkouts ([#413](https://github.com/noirbizarre/over/issues/413)) - ([0120114](https://github.com/noirbizarre/over/commit/01201144c91d9fe757dc61897fadfa99c24976e6))
- **crypt** Contextualize repository unlock prompts ([#411](https://github.com/noirbizarre/over/issues/411)) - ([81e3d32](https://github.com/noirbizarre/over/commit/81e3d32e31a6e2bfbb4d5e8068fd5e79f8020ca1))

## [0.11.0](https://github.com/noirbizarre/over/compare/0.10.1..0.11.0) - 2026-12-03

### 💫 Features

- **secrets** Support batch one-shot reads with JSON output ([#408](https://github.com/noirbizarre/over/issues/408)) - ([7376571](https://github.com/noirbizarre/over/commit/7376571cd3f8ca5e480a068a87ddc2b3274e91b2))

### 🐛 Bug Fixes

- **diff** Report rendered conflicts and artifact drift - ([7b6b431](https://github.com/noirbizarre/over/commit/7b6b431bb9da71b48789754f4f01f9c566def76f))
- **edit** Preserve formatting when updating user files ([#404](https://github.com/noirbizarre/over/issues/404)) - ([06c1fb8](https://github.com/noirbizarre/over/commit/06c1fb8dd0ac3979a338875de1f0528a36af4d8c))
- **git** Verify declared worktree registrations - ([ff98938](https://github.com/noirbizarre/over/commit/ff98938edfe4b19fc51b5b7914742b322bacb839))
- **git** Improve config diff and interactive key selection ([#403](https://github.com/noirbizarre/over/issues/403)) - ([0330686](https://github.com/noirbizarre/over/commit/0330686608c4bb89c5ad788afb190587a4115b1a))
- **plan** Validate privileged missing path ancestors - ([aa86bbf](https://github.com/noirbizarre/over/commit/aa86bbf3ad8a41f8d60beb1ac306a574bc115f7b))
- **secrets** Contextualize credential prompts and color confirmations ([#407](https://github.com/noirbizarre/over/issues/407)) - ([c1f27e6](https://github.com/noirbizarre/over/commit/c1f27e69a7fd5c39338412eca53fba57b3dc8876))
- **templates** Verify rendered link ownership - ([809136b](https://github.com/noirbizarre/over/commit/809136b96fe2b7b234ad77ae19e60377504abe9c))
- Reconcile materialization and documentation inconsistencies ([#409](https://github.com/noirbizarre/over/issues/409)) - ([10a3474](https://github.com/noirbizarre/over/commit/10a34741d6cce837b7407db6544d59d3a24f03fd))

### 📚 Documentation

- **checkout** Clarify atomic reconciliation boundaries - ([d4dc861](https://github.com/noirbizarre/over/commit/d4dc8610a568364a6e65fd646a457a4b59d0d96b))
- **config** Clarify strict git config fields - ([54b0512](https://github.com/noirbizarre/over/commit/54b0512b19192f4d7238367adfce83fe95c09ad0))
- **config** List git config selection policy - ([e32ed64](https://github.com/noirbizarre/over/commit/e32ed64edb7e85bdc10c91412499821af412907e))
- **hooks** Clarify apply lifecycle ordering - ([ec1f85c](https://github.com/noirbizarre/over/commit/ec1f85c738e2e4e4b6389bd152f08a9f4b2f5259))
- **materialization** Explain template directory expansion - ([d279be9](https://github.com/noirbizarre/over/commit/d279be90be510129edcee0b2ccbf7aa637c36af8))
- **secrets** Correct hook template reference - ([14cd3d7](https://github.com/noirbizarre/over/commit/14cd3d7cf6c5ea77e2f8a9f043e1ddc2572b0449))
- **secrets** Clarify template access to secret values - ([b169eff](https://github.com/noirbizarre/over/commit/b169eff314138dc0eac4eb636b4a79a5b7746404))

### 🧪 Tests

- **git** Expect broken stale worktree registrations - ([aa50e9b](https://github.com/noirbizarre/over/commit/aa50e9bc3f342f93c0ad29e223c9021a64c9f105))

## [0.10.1](https://github.com/noirbizarre/over/compare/0.10.0..0.10.1) - 2026-12-02

### 🐛 Bug Fixes

- **schema** Add schema headers to generated descriptors ([#401](https://github.com/noirbizarre/over/issues/401)) - ([16ee5d8](https://github.com/noirbizarre/over/commit/16ee5d8198dd531c2b6331f498fa0069e4cabd38))
- **selection** Fall back to host for ambiguous reporting context ([#398](https://github.com/noirbizarre/over/issues/398)) - ([8c1b330](https://github.com/noirbizarre/over/commit/8c1b330f1625f7a3721c31e25da4606ed7c21df0))
- **templates** Normalize machine distro facts and document template context ([#400](https://github.com/noirbizarre/over/issues/400)) - ([0db034c](https://github.com/noirbizarre/over/commit/0db034c0abcb813f829545325aaaa4729277561b))

### 📚 Documentation

- **navigation** Enable sticky header ([#402](https://github.com/noirbizarre/over/issues/402)) - ([ff8362e](https://github.com/noirbizarre/over/commit/ff8362effe4303bdadaff48554d91a0da2c0567b))

## [0.10.0](https://github.com/noirbizarre/over/compare/0.9.0..0.10.0) - 2026-12-02

### 💫 Features

- **cli** Add cd and optional shell integration ([#391](https://github.com/noirbizarre/over/issues/391)) - ([4ba4420](https://github.com/noirbizarre/over/commit/4ba4420a10f8545e1d58e386f285abf9b59ae36e))
- **edit** Add descriptor editing in the configured editor ([#392](https://github.com/noirbizarre/over/issues/392)) - ([bfe8016](https://github.com/noirbizarre/over/commit/bfe8016a1ec2ce04ab43fdbbd04f9d0a7a7c5dfe))
- **hooks** Add declarative Flatpak support ([#394](https://github.com/noirbizarre/over/issues/394)) - ([9ec4596](https://github.com/noirbizarre/over/commit/9ec45968ac51854ec43ef5210babfe6c5e0627dc))

### 🐛 Bug Fixes

- **checkout** Compare complete generated permission modes - ([d568b12](https://github.com/noirbizarre/over/commit/d568b12fdaae77452c1d45ea0750b648cc194b01))
- **git** Initialize nested submodules - ([5883f11](https://github.com/noirbizarre/over/commit/5883f1178cd00009c16e130074e01bf5877dc61d))
- **log** Prevent files from shadowing revisions - ([7f40a9f](https://github.com/noirbizarre/over/commit/7f40a9f763d343cd3367bb1b410bf7749cbe92cd))
- **restore** Prepare missing generated-file parents - ([e07fa72](https://github.com/noirbizarre/over/commit/e07fa72e9c7b0e2537fe295da72136bce1701289))
- **sync** Defer shared directory metadata finalization - ([bc7e9a0](https://github.com/noirbizarre/over/commit/bc7e9a093a2ae840b11881c1191d4e92c6ec083d))
- **sync** Classify generated previews after planned updates - ([30f8920](https://github.com/noirbizarre/over/commit/30f89208b689717dc9cb5a2e1ff3b72280a2ca9f))
- **sync** Normalize ordinary generated-checkout siblings - ([9a391c5](https://github.com/noirbizarre/over/commit/9a391c515676b0c0c4faf6c49894c49b1e2211ff))
- Reconcile checkout behavior and documentation inconsistencies ([#397](https://github.com/noirbizarre/over/issues/397)) - ([1a9b49e](https://github.com/noirbizarre/over/commit/1a9b49e6524cd85580c3474b018cb0ca757462c7))

### 📚 Documentation

- **checkout** Distinguish symlink shape from ownership - ([05ef8ad](https://github.com/noirbizarre/over/commit/05ef8ada7d91c0e26a42a0f33d0e4a9203f67752))
- **cli** Clarify interactive overlay selection - ([57f5698](https://github.com/noirbizarre/over/commit/57f56981a771e335c0da7337af922b009bfb95db))
- **git** Show staged diffs after adding files - ([6accd30](https://github.com/noirbizarre/over/commit/6accd30a466a30cf607c50b0e7dd70ccdd428e04))
- **restore** Describe inferred and interactive selection - ([a8f6669](https://github.com/noirbizarre/over/commit/a8f66699339bd108f0f621bc48340603f170887d))
- **status** Describe current git inspection responsibilities - ([f746990](https://github.com/noirbizarre/over/commit/f74699050f142ebd2822c309eaababa06b327504))
- **status** Clarify commit selection semantics - ([4dca577](https://github.com/noirbizarre/over/commit/4dca577f623ae187325d26e8cb2b99b9d248439f))

### 🧪 Tests

- **cli** Isolate apply previews from user XDG state ([#396](https://github.com/noirbizarre/over/issues/396)) - ([658244c](https://github.com/noirbizarre/over/commit/658244c394ee06c8c051bc3a0e8bf9f8e42bb612))

### 🏗️ Build

- **deps** Update all dependencies - ([bf446b1](https://github.com/noirbizarre/over/commit/bf446b17feb639685ed9361e2be45fe3906895da))
- **deps** Update mise.lock - ([70f529e](https://github.com/noirbizarre/over/commit/70f529e999b597ef1866c0e88cdd65ea7c84b3e0))
- Refresh template, enable Mr Boxington, and update dependencies ([#395](https://github.com/noirbizarre/over/issues/395)) - ([deabb65](https://github.com/noirbizarre/over/commit/deabb650ffd285886c5a57c659b752a1fb04351d))
- Merge template updates and enable Mr Boxington - ([947ffd2](https://github.com/noirbizarre/over/commit/947ffd27f01efe2285c46d74eda16f82964ae130))

### Tpl

- Render rust at main - ([a7355e6](https://github.com/noirbizarre/over/commit/a7355e6d990f397084ad2584fb547fec075b9c40))

## [0.9.0](https://github.com/noirbizarre/over/compare/0.8.0..0.9.0) - 2026-11-30

### 💫 Features

- **git** Round-trip repository configuration with overlays ([#376](https://github.com/noirbizarre/over/issues/376)) - ([b5c5048](https://github.com/noirbizarre/over/commit/b5c50489009c4aab4acb269e911ccdb9323aae9d))
- **hooks** Add package-manager builtins ([#387](https://github.com/noirbizarre/over/issues/387)) - ([e7d4516](https://github.com/noirbizarre/over/commit/e7d4516071c89491cfc3c3723fd58a2854600593))
- **secrets** Add secret rename ([#385](https://github.com/noirbizarre/over/issues/385)) - ([6539f55](https://github.com/noirbizarre/over/commit/6539f55a6bffc037be26c5de0f8fd54b2a57c53d))
- **templates** Support typed MiniJinja configuration values ([#386](https://github.com/noirbizarre/over/issues/386)) - ([f08bcf3](https://github.com/noirbizarre/over/commit/f08bcf3eaebd1068ea1e26154752a4324fce5df2))
- **templates** Add utility namespace and flatten filter ([#383](https://github.com/noirbizarre/over/issues/383)) - ([a8e381d](https://github.com/noirbizarre/over/commit/a8e381d52390ffec81c241e3de495ce2136a3180))

### 🐛 Bug Fixes

- **crypt** Accept absolute worktree paths in Git filters ([#378](https://github.com/noirbizarre/over/issues/378)) - ([d8a237b](https://github.com/noirbizarre/over/commit/d8a237bcecf77ba68d242add35e9dad8205a0ec7))
- **diff** Exclude directory entries from canonical file candidates - ([114ddf4](https://github.com/noirbizarre/over/commit/114ddf41157d6f1e810f2e26a0370c920b9f9358))
- **diff** Avoid cleaning known canonical checkout blobs twice - ([0d60d13](https://github.com/noirbizarre/over/commit/0d60d132345fd6d4aa6a9c6b3321d07791ba697d))
- **partial** Revalidate ownership before permission repair - ([191eccc](https://github.com/noirbizarre/over/commit/191ecccaa47090023a31a0ec85c911608f6e293a))
- **plan** Include metadata repairs in summary counts - ([88235e8](https://github.com/noirbizarre/over/commit/88235e8846f046041afd4d3e9b57ce27e4f9f6f6))
- **plan** Validate shared directory metadata before apply - ([0d4ec61](https://github.com/noirbizarre/over/commit/0d4ec61c3c6a2a4e68161eefafeaab042d8e0f59))
- **stage** Preserve literal Unix backslashes in index paths - ([d60a7c6](https://github.com/noirbizarre/over/commit/d60a7c654c6cf72b3b7ec9009fe1200cdf3bdf49))
-  🚨 **breaking** Harden checkout consistency and remove legacy sync ([#388](https://github.com/noirbizarre/over/issues/388)) - ([8086aab](https://github.com/noirbizarre/over/commit/8086aab8e5bb69e98badd703de1dd630b45fa11f))

### 🔨 Refactor

- **sync**  🚨 **breaking** Remove legacy declared-checkout synchronization - ([dfce581](https://github.com/noirbizarre/over/commit/dfce5816ffb52908698b07141ef292e6221715f6))

### 📚 Documentation

- **config** List current typed template consumers - ([619022a](https://github.com/noirbizarre/over/commit/619022aba1f9abe88e9fcc5bf73bd04de9cf7e6d))
- **hooks** Include builtin variants in configuration reference - ([a6362d3](https://github.com/noirbizarre/over/commit/a6362d359f7e00bfad24636d7d2dcb091270bb19))
- **secrets** Clarify bare repository command support - ([54378b2](https://github.com/noirbizarre/over/commit/54378b2d65b1576be09a6fdb603b88601a5abb67))
- **selection** Clarify restore overlay chooser behavior - ([18de740](https://github.com/noirbizarre/over/commit/18de740496b13d517eaa4221bfc5261d7c406d09))
- **selection** Describe interactive overlay fallback consistently - ([5b4769b](https://github.com/noirbizarre/over/commit/5b4769b4a29ad5b47626172f574b92d435485724))
- **state** Qualify inspection locking guarantees - ([3db63a2](https://github.com/noirbizarre/over/commit/3db63a2afae58d33d1695b148321678184943be2))
- **status** Describe materialization updates as modified - ([7cd3b9d](https://github.com/noirbizarre/over/commit/7cd3b9d3b82927aa890fc764eddfaf5cfd93cecf))
- **status** Explain generated reconciliation conflict markers - ([7297040](https://github.com/noirbizarre/over/commit/72970407da43cf8039889f62f612d3e46b4232ad))
- **status** Clarify generated short-format target paths - ([2071f28](https://github.com/noirbizarre/over/commit/2071f286ba0ad09596658caa696e29c7755f1024))

## [0.8.0](https://github.com/noirbizarre/over/compare/0.7.0..0.8.0) - 2026-11-29

### 💫 Features

- **ui** Adopt choisir for interactive prompts and overlay selection ([#372](https://github.com/noirbizarre/over/issues/372)) - ([8faca90](https://github.com/noirbizarre/over/commit/8faca90bd6aa269ce7ff9e69b91918989719fc88))

### 🐛 Bug Fixes

- **commit** Infer overlays from paths and commit current contents ([#370](https://github.com/noirbizarre/over/issues/370)) - ([6f39aff](https://github.com/noirbizarre/over/commit/6f39aff5559b51d2a62e0ee0a493ea8979cbca6f))

### 🏗️ Build

- **deps** Bump rstest from 0.28.0 to 0.29.0 ([#374](https://github.com/noirbizarre/over/issues/374)) - ([73151f4](https://github.com/noirbizarre/over/commit/73151f47b30b4991cdc3746a9bb548036b0beab0))
- **deps** Bump jsonschema from 0.61.2 to 0.63.1 ([#373](https://github.com/noirbizarre/over/issues/373)) - ([889ccc2](https://github.com/noirbizarre/over/commit/889ccc2a63997d92742baf6f07fe355e7354250d))
- **deps** Bump noyalib from 0.0.62 to 0.0.64 ([#375](https://github.com/noirbizarre/over/issues/375)) - ([64076a2](https://github.com/noirbizarre/over/commit/64076a2167adcdab72e490e90ec037e2f5b4d806))

## [0.7.0](https://github.com/noirbizarre/over/compare/0.6.1..0.7.0) - 2026-11-27

### 💫 Features

- Improve secret prompt styling and feedback ([#365](https://github.com/noirbizarre/over/issues/365)) - ([a8cc698](https://github.com/noirbizarre/over/commit/a8cc6988378e3e7b6007af5695f46febba60c8c3))
- Display nested composition dependency trees ([#364](https://github.com/noirbizarre/over/issues/364)) - ([635cf6f](https://github.com/noirbizarre/over/commit/635cf6f63dcea961706fd789055c70d9c3725022))
- Run root install hooks once for resolved overlays ([#361](https://github.com/noirbizarre/over/issues/361)) - ([a3f6825](https://github.com/noirbizarre/over/commit/a3f6825b2b608166ae3c8a7031e48943a322fd2f))

### 🐛 Bug Fixes

- **diff** Reject incomplete overlay discovery - ([792a839](https://github.com/noirbizarre/over/commit/792a8392aa8e410a081dc206ec88496d6fbac507))
- **fs** Preserve broken git boundaries on overwrite - ([98ce9fa](https://github.com/noirbizarre/over/commit/98ce9fa8fddee88153b04a244fb830e43468242e))
- **materialize** Preserve rendered artifact permission bits - ([0141b8e](https://github.com/noirbizarre/over/commit/0141b8e3835e2683830b7222310766cd471f67e8))
- **materialize** Reject non-directory checkout roots - ([771b1eb](https://github.com/noirbizarre/over/commit/771b1eb3b8d0c26639b7a4e84e2409587c44b96a))
- **materialize** Validate disposal associations consistently - ([be57732](https://github.com/noirbizarre/over/commit/be57732a8f05188f1dfaa2c648d419189b06502f))
- **new** Serialize overlay descriptors safely - ([419f6cd](https://github.com/noirbizarre/over/commit/419f6cde9ef8b2aa7fda912c02750a256429bbc7))
- **packaging** Declare git as an AUR runtime dependency - ([1338529](https://github.com/noirbizarre/over/commit/1338529a54a37dff6c05a89c07a311b0da8141ef))
- **plan** Reject unsupported filesystem nodes before reads - ([6b61225](https://github.com/noirbizarre/over/commit/6b61225544ccfdc088e026809f4b6668f3ee0856))
- **sync** List generated checkout preview effects - ([224dd9f](https://github.com/noirbizarre/over/commit/224dd9ff145a03986b9042c5857fd921ff66ed75))
- **sync** Checkpoint the reconciled source revision - ([c2e549d](https://github.com/noirbizarre/over/commit/c2e549db83ac5582940b8e7808d7b65e0a36246c))
- **unapply** Retain descendants behind scaffold blockers - ([46ff341](https://github.com/noirbizarre/over/commit/46ff341c2474befaa9b5da9fc10b5545d79d29d2))
- Align checkout safety, reconciliation, and documentation ([#369](https://github.com/noirbizarre/over/issues/369)) - ([e4a5eef](https://github.com/noirbizarre/over/commit/e4a5eef6f6d49d25c676eae8b62726f52fab8d46))
- Avoid sudo for read-only operations ([#363](https://github.com/noirbizarre/over/issues/363)) - ([0c1d761](https://github.com/noirbizarre/over/commit/0c1d761111dfc679f42ee378dcd18caf965fe273))

### 📚 Documentation

- **crypt** Describe native Windows ACL initialization - ([10dfd44](https://github.com/noirbizarre/over/commit/10dfd44b711fefc096bef9bfb076d7e5b676a9c9))
- **demo** Rerender the demo ([#367](https://github.com/noirbizarre/over/issues/367)) - ([ba611ec](https://github.com/noirbizarre/over/commit/ba611ec6bcdafebb2c2ac39d8e9b57d4ee568c48))
- **doctor** Clarify virtual checkout state importance - ([06b5835](https://github.com/noirbizarre/over/commit/06b58352a514ce8973828b5d91ad356e34956b01))
- **safety** Clarify unprivileged preview inspection - ([71ecf65](https://github.com/noirbizarre/over/commit/71ecf65429765b9098cec29cd4d7950de0c7a7ff))

### 🧪 Tests

- Normalize checkout obstruction fixture paths - ([da8faf7](https://github.com/noirbizarre/over/commit/da8faf703741a66a8d5f759fd83df0821d33c12d))

### 🏗️ Build

- **deps** Update to git tpl 0.18 ([#368](https://github.com/noirbizarre/over/issues/368)) - ([8aec6c3](https://github.com/noirbizarre/over/commit/8aec6c3f4851deba606dcd01aad8b2699131c003))
- **deps** Update to git tpl 0.18 - ([338c647](https://github.com/noirbizarre/over/commit/338c6478f89d2d79bc7b6e7b80a3813ea01d9e79))
- **deps** Update all dependencies ([#366](https://github.com/noirbizarre/over/issues/366)) - ([31c40d0](https://github.com/noirbizarre/over/commit/31c40d0087b6c92ced3c78228f755dc1337234b2))

### 🧹 Chores

- **tpl** Update template and align icon/logo naming - ([35c17ee](https://github.com/noirbizarre/over/commit/35c17ee323d19c9618493023a05caba8133f265b))

### Tpl

- Render rust at main - ([ec92e0e](https://github.com/noirbizarre/over/commit/ec92e0ea2ca770cf075b0abbd995ff8d7ca7b8d1))

## [0.6.1](https://github.com/noirbizarre/over/compare/0.6.0..0.6.1) - 2026-11-23

### 🐛 Bug Fixes

- **cli** Improve help, key management, and history defaults ([#356](https://github.com/noirbizarre/over/issues/356)) - ([0e5df05](https://github.com/noirbizarre/over/commit/0e5df05b278234d39b83331e4b9cc324733eeb0b))
- **cli** Restore colored help output - ([e27076b](https://github.com/noirbizarre/over/commit/e27076b1f75cbeded8ad784cdfcecbff30978d5d))
- **crypt** Choose a user/key before interactive acquisition ([#358](https://github.com/noirbizarre/over/issues/358)) - ([8de3f97](https://github.com/noirbizarre/over/commit/8de3f97b90945cd15796a94b43a84da9fada708e))
- **crypt** Report precise sanitized decryption failures ([#357](https://github.com/noirbizarre/over/issues/357)) - ([463556d](https://github.com/noirbizarre/over/commit/463556da0dbbecf2f620ca65ed8fa62810846310))
- **crypt** Allow revocation with reused passphrases - ([663d941](https://github.com/noirbizarre/over/commit/663d9414c5e02f8d3f5085ea29f1280270c2a0d0))
- **crypt** Identify failing native secret filter paths - ([a3bb626](https://github.com/noirbizarre/over/commit/a3bb6269786302f9bdc9e1a1ea1bfe261d81258f))
- **log** Fall back to repository history for ambiguous context - ([14de04c](https://github.com/noirbizarre/over/commit/14de04cb2090611272deab3abd1a350e7d2160a3))
- **user** Accept combined user/key references for key removal - ([b7edb03](https://github.com/noirbizarre/over/commit/b7edb0394c5d2d462ea165cd8704620c9a300fb4))
- **user** Accept positional key names - ([6f84cc5](https://github.com/noirbizarre/over/commit/6f84cc5b509284b0a7f9703a5ac4c40aca6bd0ea))
- Align overlay inspection, application, and documentation ([#359](https://github.com/noirbizarre/over/issues/359)) - ([29c2d5a](https://github.com/noirbizarre/over/commit/29c2d5a8849a8ad50b791aa27e05ca5460005df5))
- Preserve locked inspection without local crypt state - ([6786771](https://github.com/noirbizarre/over/commit/6786771f69b114f99e018c59ed79d7ebdea66839))
- Preserve unassociated directories after checkout conflicts - ([c89a7cd](https://github.com/noirbizarre/over/commit/c89a7cdf0da77d13a5c261400d89b1b5943d61e6))
- Reject symlink replacements in ordinary generated-checkout inspection - ([04c642c](https://github.com/noirbizarre/over/commit/04c642cfebba3c76f9fb78fe3d21ed97c3e9a406))
- Align diff with managed symlink identity - ([5836345](https://github.com/noirbizarre/over/commit/5836345298575670acec428ff91c5c24a4c89c9c))
- Resolve managed dangling mappings consistently - ([8d1426c](https://github.com/noirbizarre/over/commit/8d1426ca9d84f8475a109b04be88e0bcf3969625))
- Keep protected inspection read-only - ([31c6836](https://github.com/noirbizarre/over/commit/31c6836a236e2221bea6c511b89e07c14b1c7328))
- Honor target access when enumerating diffs - ([40466f0](https://github.com/noirbizarre/over/commit/40466f0a830412a4e25733a718bd06e7de9bc231))
- Enforce intermediate checkout directory ownership - ([1d16974](https://github.com/noirbizarre/over/commit/1d16974c38659f8e6d95f081c04acc753fb8e291))
- Warn about unknown sidecar attributes - ([038fa09](https://github.com/noirbizarre/over/commit/038fa09019bdf4ef5bb82fa4ef01fc761574440d))
- Preserve Git semantics for ordinary generated-checkout siblings - ([43aca58](https://github.com/noirbizarre/over/commit/43aca589dc7ac7329317bd49d0c56e5933ff1db3))
- Report overlay completion after deferred application - ([c0ed1d3](https://github.com/noirbizarre/over/commit/c0ed1d3ecd9a1c78553a2e4e6d6e962877335756))
- Inspect staged additions in generated checkouts - ([ed6f27b](https://github.com/noirbizarre/over/commit/ed6f27bea6121afc8cbe98a44d3cc29b691dfc8d))

### 📚 Documentation

- **cli** Describe user and key commands - ([e97dd28](https://github.com/noirbizarre/over/commit/e97dd28f348e634cc8d5eb13bd3696936b2b4f3e))
- Align doctor report section descriptions - ([7d1e067](https://github.com/noirbizarre/over/commit/7d1e0670227df7ca39439f38f6b3115a6bd4f75f))
- Clarify materializer operation dispatch - ([76936e7](https://github.com/noirbizarre/over/commit/76936e790cf2d9b344617baf60f131e67525b2d9))
- Clarify documentation workflow triggers - ([536f514](https://github.com/noirbizarre/over/commit/536f51403906b6d47818fe4cd9854ae020077bb0))
- Correct partial permission rationale - ([42ad136](https://github.com/noirbizarre/over/commit/42ad1363cd8d7a87963069e2303caf153e307fdb))
- Clarify commit contextual selection - ([a17155c](https://github.com/noirbizarre/over/commit/a17155ccea058aee5e4da2cded49518b61995f34))
- Clarify encryption metadata in commit scope - ([5b78921](https://github.com/noirbizarre/over/commit/5b7892197bf8ccde5fcc713659643e85749cf3d2))

### 🧪 Tests

- Normalize path assertions across platforms - ([930bfab](https://github.com/noirbizarre/over/commit/930bfab188d8e0ee8c3df7a57574fd17da84fe74))
- Renormalize tracked files after configuring clean filters - ([4aebe45](https://github.com/noirbizarre/over/commit/4aebe45ad1570c23dd11e0cf4da018f360f73caa))

### 🏗️ Build

- **deps** Bump the rust-dependencies group with 4 updates ([#350](https://github.com/noirbizarre/over/issues/350)) - ([d033e0b](https://github.com/noirbizarre/over/commit/d033e0b1996eec57fbab2d0b3538b3d19da44a51))
- **deps** Bump jsonschema from 0.52.0 to 0.61.2 ([#351](https://github.com/noirbizarre/over/issues/351)) - ([3e05e66](https://github.com/noirbizarre/over/commit/3e05e66a2eb97da3bcc7e1c87ab729879b279a7e))
- **deps** Bump noyalib from 0.0.60 to 0.0.62 ([#352](https://github.com/noirbizarre/over/issues/352)) - ([e520199](https://github.com/noirbizarre/over/commit/e520199c37e82c19cdde6c77a0bec9786d12e301))

## [0.6.0](https://github.com/noirbizarre/over/compare/0.5.1..0.6.0) - 2026-11-20

### 💫 Features

- **apply** Support skipping overlays by name or glob ([#342](https://github.com/noirbizarre/over/issues/342)) - ([a0d4a00](https://github.com/noirbizarre/over/commit/a0d4a00d3554a280abc6f1e0a7c710a1c2bd8e66))
- **devcontainer** Support read-only mounted checkouts ([#347](https://github.com/noirbizarre/over/issues/347)) - ([d8c5999](https://github.com/noirbizarre/over/commit/d8c5999e50ca2c183f6535a2027abb1c2a2382d4))
- **secrets** Read native secrets from bare repositories ([#344](https://github.com/noirbizarre/over/issues/344)) - ([f76258e](https://github.com/noirbizarre/over/commit/f76258eb8a9e1e12d73130bc196af02ba038ee7a))
- **secrets** Read locked secrets without persisting an unlock ([#343](https://github.com/noirbizarre/over/issues/343)) - ([480c408](https://github.com/noirbizarre/over/commit/480c4084853829f5b1866b778e0634bb6425a59a))

### 🐛 Bug Fixes

- **apply** Finalize published directory metadata on failure - ([4fc7ecd](https://github.com/noirbizarre/over/commit/4fc7ecdc4d7587e7c59410825135a01a329fee73))
- **apply** Finalize scaffold metadata after deferred partial writes - ([abd1bb0](https://github.com/noirbizarre/over/commit/abd1bb0991d50b29986f5554b9b85d16221c10d9))
- **checkout** Retry generated snapshot ref lock contention ([#339](https://github.com/noirbizarre/over/issues/339)) - ([10a20de](https://github.com/noirbizarre/over/commit/10a20de2e8da1fc02b6801568d4ff14646b33222))
- **crypt** Repair read-only destination permissions without rewriting - ([917c8f8](https://github.com/noirbizarre/over/commit/917c8f8b49219fee4f255aa5c7a137dc5e448ec2))
- **git** Tolerate index cache refreshes during commit preparation ([#337](https://github.com/noirbizarre/over/issues/337)) - ([f1c7bd6](https://github.com/noirbizarre/over/commit/f1c7bd62e60c8ce3223dfb7959662139e3e47596))
- **partial** Reject overlapping selected block ownership - ([3903362](https://github.com/noirbizarre/over/commit/3903362fadca8f771b85d6e3940bcb2ca713d8e8))
- **sync** Report missing targets before stale mapping checks - ([6a7bc32](https://github.com/noirbizarre/over/commit/6a7bc324203cd8fbcd3000da11076011b254f847))
- **sync** Handle local edits after virtual checkout refresh - ([f764369](https://github.com/noirbizarre/over/commit/f764369844557385aa55eff04cf1dcc133c54a27))
- Protect rendered source metadata and align checkout behavior ([#348](https://github.com/noirbizarre/over/issues/348)) - ([983493a](https://github.com/noirbizarre/over/commit/983493a65de40420c2ad89daac9ce5b14b016a58))
- Label rendered diffs as current to desired - ([86bac98](https://github.com/noirbizarre/over/commit/86bac98eec241ed64c73ca82e2d972ad90f11422))
- Correct sync conflict recovery guidance - ([25b0aae](https://github.com/noirbizarre/over/commit/25b0aaee28eb04773a763c18db063e1add5e2fe2))
- Require applied generated checkouts before sync - ([69557f6](https://github.com/noirbizarre/over/commit/69557f668fb328675057a84f2fab23d6089c41e9))
- Protect source git metadata from rendered destinations - ([2a8ffc7](https://github.com/noirbizarre/over/commit/2a8ffc768f024bb47a7849e71b930304bc994b31))
- Reconcile partial ownership, permission repair, sync, and documentation ([#346](https://github.com/noirbizarre/over/issues/346)) - ([f36843c](https://github.com/noirbizarre/over/commit/f36843cf4e4b281aec17ed76e9fd9d9fb34bea41))

### ⚡ Performance

- **crypt** Avoid PowerShell for Windows ACL operations ([#349](https://github.com/noirbizarre/over/issues/349)) - ([6999c13](https://github.com/noirbizarre/over/commit/6999c13393cb7dfcdafa561b73786d562191f06e))

### 🔨 Refactor

- **secrets** Store authenticated binary values ([#340](https://github.com/noirbizarre/over/issues/340)) - ([f0220d8](https://github.com/noirbizarre/over/commit/f0220d8d135fd82dc07f1c39bf0ea8cf9c8b4cdf))

### 📚 Documentation

- **config** Select a directory in the checkout example - ([c8570a1](https://github.com/noirbizarre/over/commit/c8570a1b32f71afa4c6beae44b97513526d1d711))
- **config** Document strict permissions object fields - ([a67e0c0](https://github.com/noirbizarre/over/commit/a67e0c02e75a2f8af124f6eb39e7b823056059c2))
- **crypt** Clarify native-secret diff bypass after rotation - ([1a68eff](https://github.com/noirbizarre/over/commit/1a68eff457e3594513cb1e8a65a0cb99953f8bea))
- **crypt** Use the native-secret diff driver in policy examples - ([163fb7c](https://github.com/noirbizarre/over/commit/163fb7c6720f50de8082fd811dbf1969b13c69f6))
- **crypt** Clarify locked one-shot secret reads - ([a03dbc1](https://github.com/noirbizarre/over/commit/a03dbc1bc0e3fcca24d8cc1beb3b96b87cbbd80c))
- **restore** Describe generated writes and metadata preservation - ([206b339](https://github.com/noirbizarre/over/commit/206b33901c3bab17704bbf466e08204225c9a646))
- **selection** Distinguish commit context from path inference - ([bda98af](https://github.com/noirbizarre/over/commit/bda98af064c9e2bd3a4339da2f7a10f767df24d2))
- **status** Align exit codes with inspection failures - ([bb28995](https://github.com/noirbizarre/over/commit/bb2899558d749e74b8b6258a77c7649bda8d563b))
- Note strict permissions object validation - ([1cfbf35](https://github.com/noirbizarre/over/commit/1cfbf35cf178fd9dc7be0770713beab7dc812157))
- Correct symlink materializer responsibilities - ([bf43f66](https://github.com/noirbizarre/over/commit/bf43f66513747e53199249811e42d8ed1ad46bde))
- Distinguish mode and ownership policies - ([de14143](https://github.com/noirbizarre/over/commit/de14143bb95ebc1c91b0d2d54bf1d562910be47f))
- Distinguish generated restore platform support - ([7f5e486](https://github.com/noirbizarre/over/commit/7f5e486ada7e2b97bad6b09761d665dfa115c0f1))
- Clarify legacy sync abort reset semantics - ([5d7c8f7](https://github.com/noirbizarre/over/commit/5d7c8f75521508a6727a3ef232aa8df6c1e846ef))
- Pass filename context in manual filter setup - ([55e0cfc](https://github.com/noirbizarre/over/commit/55e0cfc9d9011d3f6e7f9e028f0e2ca3f23b46e4))

### 🧪 Tests

- **sync** Expect pending mapped edits to report blocked - ([b269118](https://github.com/noirbizarre/over/commit/b2691187316654d2f9a4c899abed0b0109b8d4db))
- Define rendered diff symlink inspection policy - ([10ccb17](https://github.com/noirbizarre/over/commit/10ccb17904cdfa14431e098a35e7563935522d62))

### 🧹 Chores

- **template** Merge latest rust.tpl updates ([#345](https://github.com/noirbizarre/over/issues/345)) - ([5d1fd67](https://github.com/noirbizarre/over/commit/5d1fd6737ab37bb8edec281848d37fb05b4d5d05))
- **template** Merge latest rust.tpl updates - ([98ec67b](https://github.com/noirbizarre/over/commit/98ec67bcbea07a19c7f315f87aed5a497840b03a))

### Tpl

- Render rust at main - ([80f38aa](https://github.com/noirbizarre/over/commit/80f38aae4c79ead7ff0742a165aaf711508d3f7a))

## [0.5.1](https://github.com/noirbizarre/over/compare/0.5.0..0.5.1) - 2026-11-17

### 🐛 Bug Fixes

- **cli** Require confirmation for removal and discard commands ([#331](https://github.com/noirbizarre/over/issues/331)) - ([838701b](https://github.com/noirbizarre/over/commit/838701b5f6b7e6d8f316690a314e94d5c6142a64))
- **crypt** Accept filter control packets without trailing newlines ([#330](https://github.com/noirbizarre/over/issues/330)) - ([7d67f61](https://github.com/noirbizarre/over/commit/7d67f611be5e1d8eac5411f2599baee075952805))
- **status** Limit reports to overlay-managed state ([#332](https://github.com/noirbizarre/over/issues/332)) - ([72ea23f](https://github.com/noirbizarre/over/commit/72ea23fb0f51c560df876443d3688177d7ab934c))

## [0.5.0](https://github.com/noirbizarre/over/compare/0.4.0..0.5.0) - 2026-11-17

### 💫 Features

- **crypt** Commit split secrets and access metadata ([#323](https://github.com/noirbizarre/over/issues/323)) - ([dbb1962](https://github.com/noirbizarre/over/commit/dbb1962860dad4abd154f4fd065b89715157e48d))
- **sudo** Add elevated overlays, hooks, and ownership ([#325](https://github.com/noirbizarre/over/issues/325)) - ([aacb182](https://github.com/noirbizarre/over/commit/aacb182a233b45b0da353b54075ffe13e1aa2e5d))
- **templates** Add yesno filter ([#324](https://github.com/noirbizarre/over/issues/324)) - ([d51ced3](https://github.com/noirbizarre/over/commit/d51ced30d6204be3e35d64b18a1be35e27f4d2f0))

### 🐛 Bug Fixes

- **checkout** Allow sources inside shared target directories ([#326](https://github.com/noirbizarre/over/issues/326)) - ([856ce04](https://github.com/noirbizarre/over/commit/856ce044efd0353a7fa59ce8a3b7867b4d2fff22))
- **crypt** Confirm new user key passphrases ([#319](https://github.com/noirbizarre/over/issues/319)) - ([4ae4083](https://github.com/noirbizarre/over/commit/4ae408345089ce627aa2b8d767f9c57bed250513))
- **crypt** Avoid redundant bootstrap attribute guards ([#318](https://github.com/noirbizarre/over/issues/318)) - ([2c406ba](https://github.com/noirbizarre/over/commit/2c406baddedbcf091f30680d4d43b3f4245524f3))
- **data** Honor OVER_TARGET when resolving exported context - ([a3542f5](https://github.com/noirbizarre/over/commit/a3542f5d5544619ca905e29fac18f6e0bd7aaa8f))
- **git** Redact secret-bearing provisioning diagnostics - ([12e7d6f](https://github.com/noirbizarre/over/commit/12e7d6fcd5a7dca38be8ec8f83e835e4d55afbe7))
- **git** Validate worktree destinations before provisioning - ([37eee8a](https://github.com/noirbizarre/over/commit/37eee8a839516f88cb3a37bfffc7206c35193713))
- **new** Resolve absorption targets through prospective overlays - ([cf825be](https://github.com/noirbizarre/over/commit/cf825be45c3200896410b284b1b1679a8d493448))
- **new** Confine descriptor creation to the overlay repository - ([c902d52](https://github.com/noirbizarre/over/commit/c902d52f746f5ca3761e24f8f3902ac753eb1413))
- **partial** Reject inputs that break block round trips - ([10f3451](https://github.com/noirbizarre/over/commit/10f3451551d72a964c77a4037fa962b2d38d65bb))
- **plan** Guard metadata repairs against stale destinations - ([f73eda1](https://github.com/noirbizarre/over/commit/f73eda1a922961c601898d718c53ec6bc67f06ee))
- **status** Reject unresolved HEAD for declared revisions - ([4d548f4](https://github.com/noirbizarre/over/commit/4d548f4bb6ecea930e1ef29418cb48e6949f33d4))
- **sudo** Avoid macOS helper shutdown race ([#327](https://github.com/noirbizarre/over/issues/327)) - ([a4a97ad](https://github.com/noirbizarre/over/commit/a4a97ad7c138b3bc8157fcd411bf94d7ee20f173))
- **sync** Propagate preview and prompt policy to target access - ([653095d](https://github.com/noirbizarre/over/commit/653095dc44661c49ab8d24de0e74292950384f28))
- **unapply** Preserve exclusions for retained virtual checkouts - ([78be9c8](https://github.com/noirbizarre/over/commit/78be9c8a5f2744b02b9d70eeb15e585e85c0aef5))
- Reconcile overlay safety and documentation contracts ([#329](https://github.com/noirbizarre/over/issues/329)) - ([7d450ac](https://github.com/noirbizarre/over/commit/7d450accd6f202c73f600e39ca258d03715220b5))

### 📚 Documentation

- **crypt** Reconcile administrative policy with current layout - ([6990cd3](https://github.com/noirbizarre/over/commit/6990cd32a6acf8c99e2429af6df5c3b96e3b16af))
- **init** Qualify bootstrap hooks for locked checkouts - ([b867c4d](https://github.com/noirbizarre/over/commit/b867c4df4e49a95d11e7d669ce3b9297bca66d37))
- **rules** Include sudo-only assignments in validation guidance - ([4016e2b](https://github.com/noirbizarre/over/commit/4016e2b043aedb56ab037e89b011359d3a689e5d))
- **safety** Explain sudo authentication during previews - ([b61b3bf](https://github.com/noirbizarre/over/commit/b61b3bfe7118bf6486b63c7c7bf77b6cff4bafc9))
- **sync** Correct legacy abort recovery guidance - ([c683cc4](https://github.com/noirbizarre/over/commit/c683cc475720fce12acb68eb1eda7d12390a7cce))
- **unapply** Align removal comments with checkout disposal - ([ae045ff](https://github.com/noirbizarre/over/commit/ae045ff6de6dbd190561e2810671e8c027e41c82))

### 🏗️ Build

- **docker**  🚨 **breaking** Reuse binaries and simplify Feature packaging ([#316](https://github.com/noirbizarre/over/issues/316)) - ([b1e3195](https://github.com/noirbizarre/over/commit/b1e3195e698c3091de63665e60155bd2654b3482))

### 🔧 CI

- **context7** Refresh documentation and index tagged versions ([#328](https://github.com/noirbizarre/over/issues/328)) - ([5bf8530](https://github.com/noirbizarre/over/commit/5bf853080d155366597d2f2544ddeefbb99c3f7b))

## [0.4.0](https://github.com/noirbizarre/over/compare/0.3.0..0.4.0) - 2026-11-15

### 💫 Features

- **crypt** Detect repository encryption before checkout ([#306](https://github.com/noirbizarre/over/issues/306)) - ([71ecb1f](https://github.com/noirbizarre/over/commit/71ecb1f4f6f5e678fa88280c7c8fcfe06fd52b95))
- **data**  🚨 **breaking** Separate host and overlay data scopes ([#305](https://github.com/noirbizarre/over/issues/305)) - ([631ef92](https://github.com/noirbizarre/over/commit/631ef92394ff819af99f0680a6b3a7a594cb383b))
- **init** Unlock encrypted repositories before initial checkout ([#312](https://github.com/noirbizarre/over/issues/312)) - ([1ef947b](https://github.com/noirbizarre/over/commit/1ef947b592216ae5ae8006f56033b6d42ffe8ce9))
- **overlays**  🚨 **breaking** Separate host context from deployment defaults ([#311](https://github.com/noirbizarre/over/issues/311)) - ([744251d](https://github.com/noirbizarre/over/commit/744251db498e62d59356384945225de4cf4365f6))

### 🐛 Bug Fixes

- **add** Preserve symlink referents in Git ingestion - ([236314a](https://github.com/noirbizarre/over/commit/236314ac6e8699a808cfc9a4fb6e5a36901af90f))
- **crypt** Make locked Git operations safe and retry interrupted unlocks ([#310](https://github.com/noirbizarre/over/issues/310)) - ([0c4f56b](https://github.com/noirbizarre/over/commit/0c4f56b3de476956999188e4e88388812ebca65d))
- **crypt** Restore authenticated Git textconv diffs ([#298](https://github.com/noirbizarre/over/issues/298)) - ([fac2834](https://github.com/noirbizarre/over/commit/fac2834c06873bdb71c6bf3d67cd006f835738ae))
- **deps** Support system OpenSSL 4.x ([#288](https://github.com/noirbizarre/over/issues/288)) - ([2acbc0c](https://github.com/noirbizarre/over/commit/2acbc0c3ecbf632fa1a354a8de2a9f7fc252d9ab))
- **doctor** Scope checkout records to their source collection - ([ae32cd1](https://github.com/noirbizarre/over/commit/ae32cd1ada704896b793d4faec9b9fe25608115c))
- **git** Resolve declared tags consistently - ([16b119f](https://github.com/noirbizarre/over/commit/16b119f1a9ab852b32fb0c593040b82c3592614b))
- **restore** Retain ownership of deleted checkout roots - ([7d101a6](https://github.com/noirbizarre/over/commit/7d101a6d9b0355c73c36c01bef4892cb4782916d))
- **status** Retain executable modes in checkout conflicts - ([a7f5ce9](https://github.com/noirbizarre/over/commit/a7f5ce9aa51f8940e464549d20e0e6004d86fb76))
- **sync** Verify the snapshot approved before committing - ([6198a29](https://github.com/noirbizarre/over/commit/6198a2944529ec0b18201f98f86c1bf9aa3a13a3))
- Reconcile overlay behavior and documentation inconsistencies ([#314](https://github.com/noirbizarre/over/issues/314)) - ([8dc3bd7](https://github.com/noirbizarre/over/commit/8dc3bd7705f912dc1a01aedff5e917aac0c304eb))

### 📚 Documentation

- **ci** Correct the Clippy linking rationale - ([ed6dd21](https://github.com/noirbizarre/over/commit/ed6dd214fcfe6a4cc9d0c5344f1e0ce4e1d7921f))
- **contributing** Clarify template update and merge steps - ([bc4418e](https://github.com/noirbizarre/over/commit/bc4418e9c62fa71a64e787978d17440dd678e5e1))
- **crypt** Document legacy encryption migration - ([2f26cb0](https://github.com/noirbizarre/over/commit/2f26cb09e240419b9c83ebaf2ab8ce0af68b3f4d))
- **data** Correct contextual selection precedence - ([da14c5b](https://github.com/noirbizarre/over/commit/da14c5bd517172a2d1c2d0a870ed51902247340d))
- **desired** Refresh discovery and permission boundaries - ([cbbae19](https://github.com/noirbizarre/over/commit/cbbae19b9978e62cd7ec2162948e0c553c4e27ab))
- **diff** Explain locked ciphertext passthrough - ([817f2e5](https://github.com/noirbizarre/over/commit/817f2e5c2bd73fc23002bfb32d380e290428e162))
- **install** Clarify explicit dependency package access - ([deba7c6](https://github.com/noirbizarre/over/commit/deba7c6ce25655d1dbb27f29a0e96e7817a30a63))
- Reorganize guides and command references ([#290](https://github.com/noirbizarre/over/issues/290)) - ([95734b1](https://github.com/noirbizarre/over/commit/95734b1fb2770060050caa5ccf872c864cb4c340))

### 🏗️ Build

- **deps** Bump the rust-dependencies group across 1 directory with 6 updates ([#301](https://github.com/noirbizarre/over/issues/301)) - ([9ace00e](https://github.com/noirbizarre/over/commit/9ace00ed9dc960f126c4d254fc2592e2adce0c45))
- **deps** Bump aes from 0.8.4 to 0.9.4 ([#293](https://github.com/noirbizarre/over/issues/293)) - ([fbdf1ff](https://github.com/noirbizarre/over/commit/fbdf1ff1734a54da687d30847fe34bb0473571db))
- **deps** Bump noyalib from 0.0.58 to 0.0.60 ([#292](https://github.com/noirbizarre/over/issues/292)) - ([b593cc1](https://github.com/noirbizarre/over/commit/b593cc1da8e2d6c29d179ca65104b0298902ebff))
- **deps** Bump jsonschema from 0.46.10 to 0.52.0 ([#294](https://github.com/noirbizarre/over/issues/294)) - ([2cbcb9b](https://github.com/noirbizarre/over/commit/2cbcb9b0d4b221393404d3443b5a1bba93ca0d6d))
- **deps** Bump getrandom from 0.3.4 to 0.4.2 ([#296](https://github.com/noirbizarre/over/issues/296)) - ([f545036](https://github.com/noirbizarre/over/commit/f54503641d2f80b6036b0b732f18ecebe1787711))
- **deps** Bump aes-siv from 0.7.0 to 0.8.0 ([#297](https://github.com/noirbizarre/over/issues/297)) - ([c3b60cf](https://github.com/noirbizarre/over/commit/c3b60cf3d89d29a75cb2c370eaeedd0a4bc3460c))

### 🔧 CI

- **deps** Bump actions/setup-node from 6 to 7 in the actions group ([#295](https://github.com/noirbizarre/over/issues/295)) - ([aca2089](https://github.com/noirbizarre/over/commit/aca20897a14be23c9a87716c0d7046b929177d06))
- **docs** Always build docs on pull requests ([#309](https://github.com/noirbizarre/over/issues/309)) - ([f6afb84](https://github.com/noirbizarre/over/commit/f6afb84f01efe8efea6066adbef48e589fb49c9d))
- Pull LLVM profile collision fix from rust.tpl ([#308](https://github.com/noirbizarre/over/issues/308)) - ([0463152](https://github.com/noirbizarre/over/commit/0463152d8ece205b4b29e3cd116327e7ae41b3fc))
- Pull LLVM profile collision fix from rust.tpl - ([b773167](https://github.com/noirbizarre/over/commit/b773167440970b2da1f5ca2264a8c3b8d7104dea))

### Tpl

- Render rust at main - ([840fee7](https://github.com/noirbizarre/over/commit/840fee7217a5128d8f33b6c2247c0bdcab87a323))

## [0.3.0](https://github.com/noirbizarre/over/compare/0.2.1..0.3.0) - 2026-11-14

### 💫 Features

- **checkout** Compose disjoint overlays at shared targets ([#274](https://github.com/noirbizarre/over/issues/274)) - ([0ba794f](https://github.com/noirbizarre/over/commit/0ba794f1c833bc205731d0d352f694035c0be132))
- **crypt** Support Age plugins and independent access keys ([#285](https://github.com/noirbizarre/over/issues/285)) - ([d8f5b31](https://github.com/noirbizarre/over/commit/d8f5b3196f0db7cf7a40d7c8575919ba8250dcf0))
- **devcontainer** Support comma-separated overlay composition ([#278](https://github.com/noirbizarre/over/issues/278)) - ([8ef6a81](https://github.com/noirbizarre/over/commit/8ef6a81d6ca6a0d9611dbeb134fd6de5afb1d117))
- **init** Offer virtual checkout as the repository default ([#273](https://github.com/noirbizarre/over/issues/273)) - ([cb140f5](https://github.com/noirbizarre/over/commit/cb140f5c607cd64dc9ebe7850bfb267df0947a6a))
- **templates** Reverse patch rendered edits into source templates ([#281](https://github.com/noirbizarre/over/issues/281)) - ([65cde9c](https://github.com/noirbizarre/over/commit/65cde9c4ddf624c8293d01234c9f95e8d1a5230a))
- **templates** Render files through desired state ([#279](https://github.com/noirbizarre/over/issues/279)) - ([3aa33e7](https://github.com/noirbizarre/over/commit/3aa33e71f35c4fea83bd3a061d9f41d717b8393c))

### 🐛 Bug Fixes

- **checkout** Preserve filesystem safeguards in generated checkouts - ([336ff2f](https://github.com/noirbizarre/over/commit/336ff2fd4d91d91ff57a189dd2ad098f9be45eb7))
- **crypt** Protect generated snapshots at rest ([#282](https://github.com/noirbizarre/over/issues/282)) - ([cf10a45](https://github.com/noirbizarre/over/commit/cf10a45df1047ff9a43c3517313f60454e5e4e68))
- **exclude** Aggregate linked worktree block contributions - ([4ba571f](https://github.com/noirbizarre/over/commit/4ba571f8572bb37bc2c831c90a458845d88a66f3))
- **exclude** Retain historical checkout leaf protection - ([abefb04](https://github.com/noirbizarre/over/commit/abefb048af03a0e4256a73f2eccae6c12e246308))
- **sync** Preserve generated conflict outcomes in previews - ([7618152](https://github.com/noirbizarre/over/commit/7618152343badd33baaf4c1b181888d3654ecf4b))
- **sync** Protect new checkout leaves with host exclusions - ([cd2fed1](https://github.com/noirbizarre/over/commit/cd2fed153afa871428ca4d92594417fbd7012b45))
- **unapply** Retain unverifiable rendered links with attention - ([e556200](https://github.com/noirbizarre/over/commit/e556200284cc6c4416d5cd22d1ed77016f4e1ba1))
- Align generated checkout safety and lifecycle behavior ([#283](https://github.com/noirbizarre/over/issues/283)) - ([29672d9](https://github.com/noirbizarre/over/commit/29672d9ede2fbfb76ce2f2a871385c6b5b99ceb2))

### 📚 Documentation

- **apply** Describe generated artifact conflict handling - ([f9713ba](https://github.com/noirbizarre/over/commit/f9713baf34ba7781fedbb2d5bed98b458c53a765))
- **crypt** Document manual filters and session automation ([#286](https://github.com/noirbizarre/over/issues/286)) - ([2754d73](https://github.com/noirbizarre/over/commit/2754d73f31d785ba7f20c2acf8512dcb0a3be935))
- **hooks** Clarify context for multiple selected roots - ([71ecce0](https://github.com/noirbizarre/over/commit/71ecce09037de0ae527ec74760645b3bf29a648b))
- **permissions** Clarify policy for generated outputs - ([3721767](https://github.com/noirbizarre/over/commit/37217673b3bc4812d45d99f4f13c0da3ea67a715))
- **restore** Explain generated checkout recovery - ([4e67f85](https://github.com/noirbizarre/over/commit/4e67f85159de2f28b0b70edb885fe77adf2a19c9))
- **rules** Document rendering-only assignments - ([acbe742](https://github.com/noirbizarre/over/commit/acbe7421c131070110a5fbabfec0b962fa5e3f2f))
- **sync** Distinguish declared repository library APIs - ([f1c3018](https://github.com/noirbizarre/over/commit/f1c3018a78ff5df053c051bb907019cb4f3dd15c))

## [0.2.1](https://github.com/noirbizarre/over/compare/0.2.0..0.2.1) - 2026-11-13

### 🐛 Bug Fixes

- **commit** Scope staged commits to requested paths ([#269](https://github.com/noirbizarre/over/issues/269)) - ([916f338](https://github.com/noirbizarre/over/commit/916f338267b952ccf4fdd23b9d28ca250cde4492))
- **status** Keep reconciliation summaries on one line ([#270](https://github.com/noirbizarre/over/issues/270)) - ([0d920a7](https://github.com/noirbizarre/over/commit/0d920a79f7a74c11240260f87f4da20908160875))
- **status** Separate Git changes from reconciliation ([#267](https://github.com/noirbizarre/over/issues/267)) - ([296331e](https://github.com/noirbizarre/over/commit/296331e65fa5971fdd13ece3e145564d5054bc52))

## [0.2.0](https://github.com/noirbizarre/over/compare/0.1.0..0.2.0) - 2026-11-12

### 💫 Features

- **add** Support interactive partial staging - ([7b4f965](https://github.com/noirbizarre/over/commit/7b4f965b6ea4740ae054b7585ca33dc336d29a5b))
- **cli**  🚨 **breaking** Rename --root to --target and support OVER_TARGET ([#232](https://github.com/noirbizarre/over/issues/232)) - ([65adb6b](https://github.com/noirbizarre/over/commit/65adb6b1c67f1fc4b45331a2f3a0ba4e644dc0b0))
- **cli** Expose resolved overlay data as JSON ([#187](https://github.com/noirbizarre/over/issues/187)) - ([413c54c](https://github.com/noirbizarre/over/commit/413c54c8ca2925dd67a4684f2e162d297041bc2d))
- **crypt** Unify repository encryption and native secrets ([#255](https://github.com/noirbizarre/over/issues/255)) - ([95ebe8f](https://github.com/noirbizarre/over/commit/95ebe8f11028bda1dc0a17580b64fd0951161605))
- **devcontainer** Streamline the Over feature and align releases ([#230](https://github.com/noirbizarre/over/issues/230)) - ([85dc557](https://github.com/noirbizarre/over/commit/85dc55734dd9c24695036bcf72e0225a57eb6bff))
- **devcontainer** Streamline the Over feature and align releases - ([30578bd](https://github.com/noirbizarre/over/commit/30578bdb5f245df8e701cef589e69c6541e2e2bf))
- **diff**  🚨 **breaking** Make overlay diffs Git-aware ([#202](https://github.com/noirbizarre/over/issues/202)) - ([35fd2bc](https://github.com/noirbizarre/over/commit/35fd2bc859470049c3959ac9c78246a62c583343))
- **exec** Expose shared machine and paths context ([#218](https://github.com/noirbizarre/over/issues/218)) - ([ffff4a9](https://github.com/noirbizarre/over/commit/ffff4a95314bd5df8fd9ec87bd09f5d3333b8b8a))
- **hooks** Support structured templated lifecycle hooks - ([d133f3a](https://github.com/noirbizarre/over/commit/d133f3a22b7d377cbee52c5936079d92a8a415d4))
- **hooks** Add repository and overlay lifecycle hooks ([#188](https://github.com/noirbizarre/over/issues/188)) - ([a7850a6](https://github.com/noirbizarre/over/commit/a7850a6ced7496edb3a7b97d1cb0ef3088866db5))
- **init**  🚨 **breaking** Bootstrap repositories with a canonical Git remote ([#186](https://github.com/noirbizarre/over/issues/186)) - ([a36cb66](https://github.com/noirbizarre/over/commit/a36cb664eda1a43fe82258966247c54611ad96f6))
- **lint** Validate root overlay declarations ([#236](https://github.com/noirbizarre/over/issues/236)) - ([21d7313](https://github.com/noirbizarre/over/commit/21d731379e19d96681e9ca46028807eec467950b))
- **lint** Group findings by file and add JSON output ([#225](https://github.com/noirbizarre/over/issues/225)) - ([6dbacdd](https://github.com/noirbizarre/over/commit/6dbacdd688a624d497589ab6a774da00abee9fcd))
- **lint** Group diagnostics by overlay and warn transitive consumers ([#221](https://github.com/noirbizarre/over/issues/221)) - ([52cb00a](https://github.com/noirbizarre/over/commit/52cb00a96a3fcaf4abafa891667f75089fa120cb))
- **lint** Detect conflicting target ownership in composed overlays - ([2bc3054](https://github.com/noirbizarre/over/commit/2bc3054dc187ce6dcc2f5d25e832c6a2ae89956a))
- **lint** Support linting a named overlay and its uses ([#189](https://github.com/noirbizarre/over/issues/189)) - ([eed3740](https://github.com/noirbizarre/over/commit/eed374079b8fe0674b8fa9c0e982d0aa0288776f))
- **log** Add styled history and Git revision ranges ([#198](https://github.com/noirbizarre/over/issues/198)) - ([89b5707](https://github.com/noirbizarre/over/commit/89b5707ca918249818fefb1ff1241b4fdf09bcdf))
- **overlays**  🚨 **breaking** Simplify declarations to path strings ([#258](https://github.com/noirbizarre/over/issues/258)) - ([ed614c2](https://github.com/noirbizarre/over/commit/ed614c2f5aa84058cf06a3d4d1ac955e51d86aa3))
- **overlays** Unify ordered cascading path rules ([#254](https://github.com/noirbizarre/over/issues/254)) - ([08847f8](https://github.com/noirbizarre/over/commit/08847f8811753da2f6c8e30cbff194dae83253a0))
- **overlays** Infer overlay selection from context ([#233](https://github.com/noirbizarre/over/issues/233)) - ([9c29c5f](https://github.com/noirbizarre/over/commit/9c29c5f9192cab77283bc30ac2d3ec4ccc3f1609))
- **overlays** Simplify scoped mode and permission rules ([#199](https://github.com/noirbizarre/over/issues/199)) - ([bd2b8b9](https://github.com/noirbizarre/over/commit/bd2b8b92a4c232e1e93b505327e09a7a8f9fcfb8))
- **overlays** Support hierarchical .overignore files ([#181](https://github.com/noirbizarre/over/issues/181)) - ([8461cb4](https://github.com/noirbizarre/over/commit/8461cb4c8d6f23196aac30bca2a1388665b884a4))
- **overlays** Expose resolved data in execution contexts ([#182](https://github.com/noirbizarre/over/issues/182)) - ([9cea06e](https://github.com/noirbizarre/over/commit/9cea06edc131d547cf6542585628028844f62b9f))
- **overlays**  🚨 **breaking** Add directory mappings and checkout staging ([#176](https://github.com/noirbizarre/over/issues/176)) - ([5446810](https://github.com/noirbizarre/over/commit/54468104e3e4456415eae9b50b99bfdeba8b024f))
- **restore** Restore selected virtual-checkout files ([#210](https://github.com/noirbizarre/over/issues/210)) - ([5b9aa41](https://github.com/noirbizarre/over/commit/5b9aa41e395890df60bd37075ab67c4789c0e3c1))
- **schema** Publish root and overlay configuration schemas ([#240](https://github.com/noirbizarre/over/issues/240)) - ([8df7fad](https://github.com/noirbizarre/over/commit/8df7fadcd9390f5c0abc71fc8b89383f27359052))
- **secrets** Add provider-neutral resolution and hook interpolation ([#219](https://github.com/noirbizarre/over/issues/219)) - ([22e0017](https://github.com/noirbizarre/over/commit/22e0017c2055f6e2dbb5f73fee64e9add07a612e))
- **secrets** Add Age encryption and repository-local secret store ([#217](https://github.com/noirbizarre/over/issues/217)) - ([4225406](https://github.com/noirbizarre/over/commit/4225406042664979438b0142fa5d54e1adbe0a5d))
- **status**  🚨 **breaking** Consolidate resolved overlay inspection - ([e51edfe](https://github.com/noirbizarre/over/commit/e51edfe1ce75e269404552901bf7802af2f23b7d))
- **sync** Optionally pull and push the Over source repository ([#237](https://github.com/noirbizarre/over/issues/237)) - ([c874059](https://github.com/noirbizarre/over/commit/c874059a1569870b6c5f2e9055447e19f3e59ace))
- **ui** Add shared spinners and overlay apply progress ([#241](https://github.com/noirbizarre/over/issues/241)) - ([35dd2a2](https://github.com/noirbizarre/over/commit/35dd2a2eca3a12c482ea79cdeb3702b8bb745ab1))

### 🐛 Bug Fixes

- **add** Canonicalize full-file checkout staging - ([23ae17a](https://github.com/noirbizarre/over/commit/23ae17a81d26a1342dd3da9631ae6b1453a6d3e7))
- **add** Reject symlink ancestors before full-file staging - ([2261b67](https://github.com/noirbizarre/over/commit/2261b67ed37098dc694a29f265d525c6dc16b73d))
- **add** Preserve imported symlink referents across sidecar encoding - ([b23bf53](https://github.com/noirbizarre/over/commit/b23bf53cd084928a82258b23f792b3e794c55214))
- **add** Reject ignored symlink ingestion before prompting - ([417d114](https://github.com/noirbizarre/over/commit/417d11465c328ee8cec35b1f675e398d4086d9ce))
- **apply** Preflight composed ownership before side effects - ([5db6551](https://github.com/noirbizarre/over/commit/5db65514d8120ef826d1c08c3de9f8e7a385e723))
- **checkout** Initialize virtual checkouts in existing directories ([#243](https://github.com/noirbizarre/over/issues/243)) - ([57fe5d2](https://github.com/noirbizarre/over/commit/57fe5d25359223caec1a54fb6c16732a7be1adc5))
- **checkout** Recognize raw HEAD content with stale checkpoints - ([aafb072](https://github.com/noirbizarre/over/commit/aafb072441fe040848b904f10bff4dfceb6fcde1))
- **checkout** Share canonical Git snapshots across comparisons - ([60f2b20](https://github.com/noirbizarre/over/commit/60f2b20a8530cee05f5b970fadbe61bb478ae1e6))
- **ci** Ignore generated release files in prek ([#203](https://github.com/noirbizarre/over/issues/203)) - ([8043bc8](https://github.com/noirbizarre/over/commit/8043bc837e5f907af7636a1d01edfa49bb42fd0d))
- **cli** Reject missing overlay selection with no-prompt - ([1435164](https://github.com/noirbizarre/over/commit/1435164d99f7b333aee419620b27c103df68b8ca))
- **commit** Exclude intent-to-add placeholders from staged content - ([3636ca4](https://github.com/noirbizarre/over/commit/3636ca449cb0437237b757ad119c1401e4228e15))
- **commit** Publish filtered source worktree content - ([311923f](https://github.com/noirbizarre/over/commit/311923f7b77bd406fcd01f2947ecce5e2953f6f9))
- **commit** Preserve native source metadata through transactions - ([2770da1](https://github.com/noirbizarre/over/commit/2770da13589d4395d36e5b703316fc70cbf735eb))
- **config** Warn and ignore unknown overlay keys ([#222](https://github.com/noirbizarre/over/issues/222)) - ([aaf09cf](https://github.com/noirbizarre/over/commit/aaf09cf9813534bc3a66c403e80987ed638da8b9))
- **desired** Preserve compatible partial claims with mappings - ([bfbf55f](https://github.com/noirbizarre/over/commit/bfbf55f6e663e0924b5f7136018990877c021464))
- **devcontainer** Make feature installation and lifecycle reliable ([#226](https://github.com/noirbizarre/over/issues/226)) - ([55638e3](https://github.com/noirbizarre/over/commit/55638e3771002143d85bc2e8837c5448f1930106))
- **devcontainer** Align dotfiles home default - ([ea6547c](https://github.com/noirbizarre/over/commit/ea6547cc5b7d53f3fc33461ed3c0a87dd3f78297))
- **diff** Report missing hard-link sources without aborting - ([07ecc51](https://github.com/noirbizarre/over/commit/07ecc51c011f7f2854d7d38de0576d126ab0f240))
- **diff** Recognize hard-link identity in link diagnostics - ([eb7c3a8](https://github.com/noirbizarre/over/commit/eb7c3a88afb3a14b79552de8c11c8a0e9e4c7292))
- **doctor** Group lint diagnostics and check existing exclusions ([#247](https://github.com/noirbizarre/over/issues/247)) - ([395c352](https://github.com/noirbizarre/over/commit/395c352ec8b4fe8fb431183ff7057c4189d6f138))
- **doctor** Inspect state without creating diagnostic locks - ([2995e0e](https://github.com/noirbizarre/over/commit/2995e0e927b0d28be5337888668d584a9f18d425))
- **git** Preserve ignored files during revision checkout - ([4b85dac](https://github.com/noirbizarre/over/commit/4b85dac91816662d00eb4ce094b2433111685529))
- **git** Reconcile explicit fetch refspecs on existing remotes - ([5d3bd5c](https://github.com/noirbizarre/over/commit/5d3bd5c0eb184988450eeab66f3063edd2b73e52))
- **git** Keep add preview overlay selection read-only - ([763ea8f](https://github.com/noirbizarre/over/commit/763ea8f5600e9e2806cae3f3ab58a5210dce2604))
- **install** Preserve per-descriptor manager eligibility - ([9ef07b7](https://github.com/noirbizarre/over/commit/9ef07b7cd50ad3a6bd9da6418454c9549a527ac4))
- **install** Resolve cargo home paths against execution root - ([5ade8f8](https://github.com/noirbizarre/over/commit/5ade8f83ec7e9f980b73771176e9889937107e06))
- **install** Discover managers in dependency-only compositions - ([3583ac9](https://github.com/noirbizarre/over/commit/3583ac95266199a91f31c456a3a87a6ed2dfdda1))
- **install** Honor no-uses during package collection - ([a0d827b](https://github.com/noirbizarre/over/commit/a0d827b8121b0e80556a6c4fb3625da371bc6157))
- **new** Construct prospective overlays for ingestion previews - ([d9935c2](https://github.com/noirbizarre/over/commit/d9935c2b99ec052711c3682ddb3984801ab4b829))
- **overlays** Validate Git logical keys before routing - ([23c1e78](https://github.com/noirbizarre/over/commit/23c1e782a326ac7d8c1eefa4694001aaee1378a7))
- **ownership** Prune ignored checkout source subtrees - ([40f1abb](https://github.com/noirbizarre/over/commit/40f1abb13239f04d86d13b04cf178059e4f597db))
- **ownership** Resolve replaced scaffolds prospectively - ([3c42946](https://github.com/noirbizarre/over/commit/3c42946c8f5658757d0bf4c1c97fe0e8d3059527))
- **partial** Canonicalize optional terminal newline comparisons - ([c01bc1b](https://github.com/noirbizarre/over/commit/c01bc1bec94c5935d5e27300647bfae7a25c0455))
- **paths** Share template namespaces across desired path resolution - ([80b9cde](https://github.com/noirbizarre/over/commit/80b9cde5aff0ef5f828d81cce4a2036fcff2a850))
- **plan** Reject file ancestors consistently on Windows - ([952bed4](https://github.com/noirbizarre/over/commit/952bed4887fe0820cdee038648cf923c1df153bc))
- **plan** Defer children until scaffold replacement is authorized - ([ca302c0](https://github.com/noirbizarre/over/commit/ca302c07b77ecc167e5bb61f502ee1d9a8a7b9a0))
- **restore** Preserve native metadata when detaching macOS hard links - ([f084dc4](https://github.com/noirbizarre/over/commit/f084dc4275d054ddfb149ea28e83bae7b673f525))
- **safety** Strengthen destructive-operation safeguards ([#211](https://github.com/noirbizarre/over/issues/211)) - ([6203e59](https://github.com/noirbizarre/over/commit/6203e595127119a35d548868a8f7d0450da7a3a6))
- **selection** Reserve Git administration boundaries - ([35d53e0](https://github.com/noirbizarre/over/commit/35d53e00e0c0adac83ef16ae0c9e935e2820bf53))
- **status** Report blocked scaffold children without inspecting them - ([01a8367](https://github.com/noirbizarre/over/commit/01a836746a78f19b7c64b25eaf60061e699bac2c))
- **status** Centralize Git diagnostics and summarize doctor health ([#251](https://github.com/noirbizarre/over/issues/251)) - ([6af8c11](https://github.com/noirbizarre/over/commit/6af8c11e98d0ca6c8ce823534c7f0bf491df11d0))
- **status** Limit inspection to overlay files and improve report readability ([#249](https://github.com/noirbizarre/over/issues/249)) - ([de16bbe](https://github.com/noirbizarre/over/commit/de16bbe53436a1ed93df8ee64f5f5db082d17134))
- **sync** Preflight and order virtual checkout shape transitions - ([4af85f6](https://github.com/noirbizarre/over/commit/4af85f65a0ac362c82b0e65fea0d8d1c68ef67e6))
- **sync** Short-circuit abort for virtual checkout units - ([51dc74a](https://github.com/noirbizarre/over/commit/51dc74a626634c8f004719fbae17d43a3ddd80a9))
- **ui** Shorten home paths across all commands ([#263](https://github.com/noirbizarre/over/issues/263)) - ([ff0be47](https://github.com/noirbizarre/over/commit/ff0be47e5bf1936b22e9cbea71bd1d2de1c15070))
- **ui** Simplify reconciliation and hook summaries ([#260](https://github.com/noirbizarre/over/issues/260)) - ([c13cbdd](https://github.com/noirbizarre/over/commit/c13cbdd9c32d33f64242f2bc673d111daa3079fd))
- **ui** Apply semantic colors consistently across CLI output ([#250](https://github.com/noirbizarre/over/issues/250)) - ([fc9df75](https://github.com/noirbizarre/over/commit/fc9df755b291559e52e2185bba593fa6047c9b72))
- **ui** Use theme-colored text glyphs for status indicators ([#242](https://github.com/noirbizarre/over/issues/242)) - ([4e7ab72](https://github.com/noirbizarre/over/commit/4e7ab729e239c45d44f87c1246dbc9fa07873039))
- **unapply** Revalidate checkout content using canonical Git semantics - ([7076ca3](https://github.com/noirbizarre/over/commit/7076ca30746fbdd25177548dbc50b0577bb278aa))
- Reconcile overlay safety and documentation consistency ([#262](https://github.com/noirbizarre/over/issues/262)) - ([2921da8](https://github.com/noirbizarre/over/commit/2921da8cb77aefaf0cf710445788db5d68bd5cb0))
- Align overlay workflows, safety boundaries, and documented behavior ([#213](https://github.com/noirbizarre/over/issues/213)) - ([7fa675f](https://github.com/noirbizarre/over/commit/7fa675ffaaad964dbfe7651d9fe9d6a3a4035804))

### 🔨 Refactor

- **git** Remove unused stateful overlay selection helper - ([94deabf](https://github.com/noirbizarre/over/commit/94deabf275741d5988af704a47108ce31f3a8e02))
- **install**  🚨 **breaking** Replace package installation with lifecycle hooks ([#220](https://github.com/noirbizarre/over/issues/220)) - ([91e1d3e](https://github.com/noirbizarre/over/commit/91e1d3e5aea6ab60808cbca786c665f3b658abf1))
- **json** Standardize CLI output with console-json ([#238](https://github.com/noirbizarre/over/issues/238)) - ([94b86a4](https://github.com/noirbizarre/over/commit/94b86a4612773392e22e8404b9cefb9a50a1a794))

### 📚 Documentation

- **agents** Clarify inward dependency boundaries - ([6540ef7](https://github.com/noirbizarre/over/commit/6540ef7723fb21cd0b81b17f4314e25c8793040d))
- **agents** Describe current diff module responsibilities - ([69854a3](https://github.com/noirbizarre/over/commit/69854a360f1bc5305a0315766d3f85884730fbdb))
- **checkout** Correct lost association recovery guidance - ([87d4af2](https://github.com/noirbizarre/over/commit/87d4af2ca051ac9b20a953435a9b22f23b7d1a67))
- **cli** Qualify crypt and access repository discovery - ([db316ab](https://github.com/noirbizarre/over/commit/db316ab71629349cc1812f0f52d75cb6b1c89eb6))
- **data** Clarify terminal and piped JSON formatting - ([7b0a5fd](https://github.com/noirbizarre/over/commit/7b0a5fd68486a4cfe63499d2b44baac48e538bcc))
- **demo** Refresh the overlay workflow recording ([#239](https://github.com/noirbizarre/over/issues/239)) - ([a2f6490](https://github.com/noirbizarre/over/commit/a2f6490b6c97e52e612232bcc0015269ff3b5802))
- **desired** Correct declared repository synchronization guidance - ([7bbdf6b](https://github.com/noirbizarre/over/commit/7bbdf6bf0a9b07009b0a60e17c0f9b86ada662f5))
- **doctor** Correct named runtime inspection scope - ([2237fa7](https://github.com/noirbizarre/over/commit/2237fa7fa3a31239128ba50f0037389e2deda3a6))
- **faq** Explain Over's origins and compare alternatives ([#256](https://github.com/noirbizarre/over/issues/256)) - ([1e4c11f](https://github.com/noirbizarre/over/commit/1e4c11f84dfb294654a6f14e4583cf76472d17f0))
- **git** Clarify retained plaintext exclusion safeguards - ([3a49ad7](https://github.com/noirbizarre/over/commit/3a49ad76a65ec2caa3172d0ab44456ecea2485ba))
- **install** Remove unsupported registry-based binstall instructions - ([5bce987](https://github.com/noirbizarre/over/commit/5bce9872171066413a676945dfae676f1ce372a1))
- **overlays** Clarify optional local descriptors in getting started - ([844d653](https://github.com/noirbizarre/over/commit/844d653b9e3f17704492a535141283fb430cb840))
- **partial** Correct sidecar duplicate precedence contract - ([47db72e](https://github.com/noirbizarre/over/commit/47db72ec48a99fdc8f5f9a0f127ea2ae2c888f24))
- **plan** Describe preflight before repository provisioning - ([84aa766](https://github.com/noirbizarre/over/commit/84aa7660aee391766fe4590507a6ef8b755103e4))
- **readme** Match supported platforms to release artifacts - ([90ace31](https://github.com/noirbizarre/over/commit/90ace31c29345cfbb7ced128bee5f04e99cefe64))
- **restore** Explain protected content and historical index restrictions - ([37fb04b](https://github.com/noirbizarre/over/commit/37fb04bfed038f2eba214415c7e08bc0e54150d5))
- **secrets** Clarify recoverable native session fallback - ([0336882](https://github.com/noirbizarre/over/commit/03368822217fb3de0cd98cece99bee0be8fff283))
- **secrets** Distinguish native unlock from legacy credentials - ([a8f089d](https://github.com/noirbizarre/over/commit/a8f089d9a5b11316fb4cafcd4bd49afb0e7b4d9a))
- **selection** Remove obsolete overlay chooser examples - ([ea634cd](https://github.com/noirbizarre/over/commit/ea634cdf7bb5434df76fae89adf38df657031a65))
- **selection** Qualify explicit sidecar referent protection - ([0bfcc63](https://github.com/noirbizarre/over/commit/0bfcc63a4f3fe123c2c58f586b5dc3aabcd2289c))
- **selection** Explain reserved Git administration paths - ([a0829c3](https://github.com/noirbizarre/over/commit/a0829c3ae7b442be3ccff7bd54fad3e591d5526e))
- **status** Clarify commit conflict and staging contracts - ([df75f8f](https://github.com/noirbizarre/over/commit/df75f8f2049537ecbb8a9df0f0b2fe8efbc4c28a))
- **status** Explain manual origin URL repair - ([fdb4396](https://github.com/noirbizarre/over/commit/fdb4396576335b18d8ef828d39985da18b620418))
- **sync** Clarify hard-reset abort semantics - ([e8f4869](https://github.com/noirbizarre/over/commit/e8f4869299a631a0a1050b9adae877ec6b2512e4))
- **tooling** Correct Clippy validation guidance - ([42c9e93](https://github.com/noirbizarre/over/commit/42c9e93b2bb573aefce7e92420b7415a22bef9ee))
- **unapply** Describe retained directory reporting - ([f1923eb](https://github.com/noirbizarre/over/commit/f1923eb440b29d56f9dc2aea668cf1f3b843e529))
- **xdg** Clarify unrecoverable checkout association state - ([c8de191](https://github.com/noirbizarre/over/commit/c8de19145e4e3d09779a2c256729980b2676a254))
- L add unified configuration reference and small changes ([#259](https://github.com/noirbizarre/over/issues/259)) - ([1f360d0](https://github.com/noirbizarre/over/commit/1f360d0d7822de93ab81a5b757affee200bf4c90))
- Simplify the getting-started walkthrough ([#224](https://github.com/noirbizarre/over/issues/224)) - ([91625dc](https://github.com/noirbizarre/over/commit/91625dcc20f42a3d53b7bf85b6fcc99208da08b1))
- Restructure user guide and reference documentation ([#207](https://github.com/noirbizarre/over/issues/207)) - ([877794f](https://github.com/noirbizarre/over/commit/877794f78a310c02b80093694ceb06686afaf475))
- Correct virtual checkout link after main sync - ([dbd6f19](https://github.com/noirbizarre/over/commit/dbd6f19de2b57839edfe0a92b807d2b9d88e5039))

### 🧪 Tests

- **checkout** Scope Unix snapshot fixtures to Unix - ([bf2c450](https://github.com/noirbizarre/over/commit/bf2c450acd96f6732051e20adc8967893058cd07))
- **install** Normalize expected descriptor paths on Windows - ([5a2a36b](https://github.com/noirbizarre/over/commit/5a2a36ba27625571b039e25fec48988c793dc115))

### 🏗️ Build

- **deps** Update mise.lock - ([f1beb51](https://github.com/noirbizarre/over/commit/f1beb5168fa8bdcd733c670073c9e5d440aed65a))
- **deps** Bump minijinja ([#177](https://github.com/noirbizarre/over/issues/177)) - ([d32a148](https://github.com/noirbizarre/over/commit/d32a1487fada60df1e672feb0def8fa24de69457))
- **deps** Bump the rust-dependencies group with 4 updates ([#175](https://github.com/noirbizarre/over/issues/175)) - ([4c7d98f](https://github.com/noirbizarre/over/commit/4c7d98f6bfcf302a43b7d3b8439ca376b7d59786))
- **deps** Bump the rust-dependencies group with 2 updates ([#171](https://github.com/noirbizarre/over/issues/171)) - ([382d7bc](https://github.com/noirbizarre/over/commit/382d7bc8cf963b56327001fb908f137ce5edcbda))
- **deps** Bump rstest from 0.27.0 to 0.28.0 ([#172](https://github.com/noirbizarre/over/issues/172)) - ([0315aa2](https://github.com/noirbizarre/over/commit/0315aa2ff5c789adb606877d30d92c88d5ddda44))
- **deps** Bump noyalib from 0.0.57 to 0.0.58 ([#173](https://github.com/noirbizarre/over/issues/173)) - ([0205549](https://github.com/noirbizarre/over/commit/0205549b9d68d8137af32c5480144f80da167162))

### 🔧 CI

- **coverage** Make diagnostic coverage uploads debug-only and best-effort ([#208](https://github.com/noirbizarre/over/issues/208)) - ([c5cb709](https://github.com/noirbizarre/over/commit/c5cb70961e7aea8962ae63e4c78c85388850608d))
- **devcontainer** Rename Dev Container and Docker workflows - ([c2e90ce](https://github.com/noirbizarre/over/commit/c2e90ce6a540d1105681df7693ffccc2e456ac90))
- Distinguish documentation build and publication jobs ([#229](https://github.com/noirbizarre/over/issues/229)) - ([606c278](https://github.com/noirbizarre/over/commit/606c2783983019b9db45aa8404f95719703aad12))
- Restore main CI after overlay feature merges ([#185](https://github.com/noirbizarre/over/issues/185)) - ([4fff023](https://github.com/noirbizarre/over/commit/4fff023cb0977dac12ad0abfc03ece2e48a45bee))

### 🧹 Chores

- **lint** Remove obsolete markdownlint configuration - ([196d020](https://github.com/noirbizarre/over/commit/196d0205d1c3b774afeb3b44354d580c801b1dc9))
- **template** Merge documentation job names update - ([e31078b](https://github.com/noirbizarre/over/commit/e31078b3eb8d4a12cc06ad2c81c629d12471c2bb))
- **template** Merge upstream tools markers and documentation job names - ([886206d](https://github.com/noirbizarre/over/commit/886206d26ef8ffd992b7fe41956d393f5c3b2a64))
- **template** Sync with latest rust.tpl ([#200](https://github.com/noirbizarre/over/issues/200)) - ([109f9f2](https://github.com/noirbizarre/over/commit/109f9f2880981533d3db09413eb7c82e1962f52d))
- **template** Sync with main before submission - ([8e435cf](https://github.com/noirbizarre/over/commit/8e435cf3a1ce14c0fd59b72ec310028a6c831d87))
- **template** Finalize tool lock and documentation checks - ([325f8a4](https://github.com/noirbizarre/over/commit/325f8a49afbf497420e7e7dfd9d3d8395e57c1d4))
- **template** Merge latest rust.tpl updates - ([3f0ddbc](https://github.com/noirbizarre/over/commit/3f0ddbc148a57ee1df79c69793cb7a59c79c7ce6))
- Merge main into documentation job names branch - ([2ab2774](https://github.com/noirbizarre/over/commit/2ab2774f0f05a443157ccbd4d7991c6b30105c0d))

### Tpl

- Render rust at main - ([6a51b16](https://github.com/noirbizarre/over/commit/6a51b16b597ecaededfb153bc5f25a1540d7e11a))
- Render rust at main - ([7fa1a34](https://github.com/noirbizarre/over/commit/7fa1a341e7f70bf70fad70e0372511b28250ab14))
- Render rust at main - ([00aca87](https://github.com/noirbizarre/over/commit/00aca87d00c3fbc43ecc07d8e344653697501bf9))
- Render rust at main - ([854b0ac](https://github.com/noirbizarre/over/commit/854b0ac0f8a75be79fb619efc0df2f07a7e42014))
- Render rust at main - ([86c59e9](https://github.com/noirbizarre/over/commit/86c59e9a5515313d7ad200f0e0bdc24390c50ddb))
- Render rust at main - ([7de2b79](https://github.com/noirbizarre/over/commit/7de2b79902f8d7217162c5292bfc7e70a26c1884))
- Render rust at main - ([f565d94](https://github.com/noirbizarre/over/commit/f565d94fb70e1d29f490709a0591643419c563d1))
- Render rust at main - ([bb180d6](https://github.com/noirbizarre/over/commit/bb180d634fd91e884674a35d5afffbf43bc55a00))

## 0.1.0 - 2026-10-22

### 💫 Features

- **add** Initial `add` command - ([e28b161](https://github.com/noirbizarre/over/commit/e28b1618cf51df888886f0d3dd7ac053d16c8560))
- **apply** Display overlay picker when name is omitted ([#38](https://github.com/noirbizarre/over/issues/38)) - ([9cf3060](https://github.com/noirbizarre/over/commit/9cf30605a6c616aeda2bf4c906b2e53d03d66a1b))
- **apply** Prompt on conflict - ([81f6a3d](https://github.com/noirbizarre/over/commit/81f6a3d1eb6d40062a0a987b1af51cedc2a23bb1))
- **cli** Implement --no-uses flag for apply command - ([8fd21d1](https://github.com/noirbizarre/over/commit/8fd21d19b23f694706197ae7c50a37f78d9643a3))
- **cli** Add shell completion generation command ([#70](https://github.com/noirbizarre/over/issues/70)) - ([d4afef7](https://github.com/noirbizarre/over/commit/d4afef7c5ad61cf3046256f9d09902ed78d0f920))
- **desired** Add file permission metadata resolved via hierarchical rules for partial files ([#136](https://github.com/noirbizarre/over/issues/136)) - ([8e2cf85](https://github.com/noirbizarre/over/commit/8e2cf8550d76d4c5a98665ca7dd9df1f43474094))
- **desired** Add canonical desired filesystem state model ([#116](https://github.com/noirbizarre/over/issues/116)) - ([27c9ab2](https://github.com/noirbizarre/over/commit/27c9ab2fbb9aec66ade406f185d959a80c6779dd))
- **devcontainer** Provide a devcontainer feature to load dotfiles with over - ([c3de3fa](https://github.com/noirbizarre/over/commit/c3de3fa6502b78be506bb7b9d81ba494317fa79c))
- **diff** Add over diff command comparing desired and actual state ([#120](https://github.com/noirbizarre/over/issues/120)) - ([71b3708](https://github.com/noirbizarre/over/commit/71b37080d8d3a16c3620f4a223616ea26679b80d))
- **doctor** Add over doctor to aggregate diagnostics and repair malformed exclude blocks - ([58c276f](https://github.com/noirbizarre/over/commit/58c276f4fc5a46aaa0b13552bca324eed07c3098))
- **git** Remove owned exclude entries on over unapply ([#152](https://github.com/noirbizarre/over/issues/152)) - ([c37dafa](https://github.com/noirbizarre/over/commit/c37dafa84ac543af5aec33ee5a275a905be8d4ff))
- **git** Exclude overlay-managed paths from target repo's git status on apply ([#151](https://github.com/noirbizarre/over/issues/151)) - ([4468abd](https://github.com/noirbizarre/over/commit/4468abd28ad4363d2f98a83311d983647655dbc9))
- **git** Add per-worktree config support - ([7fc33f9](https://github.com/noirbizarre/over/commit/7fc33f9c8f56d78cba7081435f71de8a0fb514fe))
- **git** Advanced git config - ([4bf119d](https://github.com/noirbizarre/over/commit/4bf119dcdc4ac573d6029ffd660b087703b6ace1))
- **git-over** Inital `git-over` implementation - ([2fb3d2c](https://github.com/noirbizarre/over/commit/2fb3d2cd2f008b10433b72fe608d5f126118810a))
- **help** Add colors to help - ([61004e7](https://github.com/noirbizarre/over/commit/61004e72ad383b0f5e78798e5d4f237758cbc3be))
- **install** Parse config - ([ede64a8](https://github.com/noirbizarre/over/commit/ede64a8b527a86a5fbdea0bfba46c93ffad21deb))
- **link** Basic complict and overwriting handling - ([540d20e](https://github.com/noirbizarre/over/commit/540d20e83b6e9ce66320cfdf0bd14c5d47d6def1))
- **lint** Show precise diagnostics with file locations and key suggestions ([#47](https://github.com/noirbizarre/over/issues/47)) - ([957803e](https://github.com/noirbizarre/over/commit/957803ee4963273a201ab1920b342b49fc2e1229))
- **lint** Add a `over lint` command - ([faf4851](https://github.com/noirbizarre/over/commit/faf4851a3234f36c0440d12d210b01b71e84434b))
- **list** Implement --tree view for overlay listing ([#72](https://github.com/noirbizarre/over/issues/72)) - ([0996a8b](https://github.com/noirbizarre/over/commit/0996a8bf64f819681b1d88a07358f67296bb3b63))
- **materialize** Add virtual checkout materialization with commit/log/sync integration ([#141](https://github.com/noirbizarre/over/issues/141)) - ([a20d8e8](https://github.com/noirbizarre/over/commit/a20d8e8c64a2662d851f7a93edf486b4364a77b4))
- **materialize** Migrate legacy symlink-only installations with no prior XDG state ([#135](https://github.com/noirbizarre/over/issues/135)) - ([e5bd02c](https://github.com/noirbizarre/over/commit/e5bd02cf8850f929a0791eca8886dc205174f429))
- **materialize** Introduce Materializer backend registry ([#118](https://github.com/noirbizarre/over/issues/118)) - ([8e5ee41](https://github.com/noirbizarre/over/commit/8e5ee417c78b3c08b8b141fbedeebc4219b6723b))
- **mount** Add support for worktrees - ([7cab6ad](https://github.com/noirbizarre/over/commit/7cab6ad3d93156ac72e5e37419ccbbc56803adf4))
- **new** Initial implementation of the `new` command - ([933343c](https://github.com/noirbizarre/over/commit/933343cf87115eb9d883002c926fc28aeef8df9c))
- **overlay** Add exclude glob patterns for apply and add ([#42](https://github.com/noirbizarre/over/issues/42)) - ([ec501e6](https://github.com/noirbizarre/over/commit/ec501e62824d5ad00c08ec813541e90495d3e17c))
- **overlays** Add default_overlay selection for apply/unapply/status/diff/sync ([#133](https://github.com/noirbizarre/over/issues/133)) - ([b2725e1](https://github.com/noirbizarre/over/commit/b2725e171dbeb6bca81c037d611462d5275bac83))
- **overlays** Root-declared overlays extend descriptor discovery ([#132](https://github.com/noirbizarre/over/issues/132)) - ([bfb8f8a](https://github.com/noirbizarre/over/commit/bfb8f8a8899ba924eff9672b62ff8e032981847b))
- **overlays** Materialization rules with defaults and path/subtree overrides ([#131](https://github.com/noirbizarre/over/issues/131)) - ([f3b2f77](https://github.com/noirbizarre/over/commit/f3b2f771a98e2a10caeb9b54a505ac8bd62ec915))
- **partial** Add partial file management via managed blocks ([#124](https://github.com/noirbizarre/over/issues/124)) - ([8acbf30](https://github.com/noirbizarre/over/commit/8acbf30bcde61d1589d66179e2f503bb51e91032))
- **plan** Reconcile materialization rule changes as explicit migrations ([#134](https://github.com/noirbizarre/over/issues/134)) - ([9c7bbe9](https://github.com/noirbizarre/over/commit/9c7bbe9dbdf005bebff02cef5c45cc4124c3e5e0))
- **plan** Add execution plan and reconciliation pipeline ([#117](https://github.com/noirbizarre/over/issues/117)) - ([46be098](https://github.com/noirbizarre/over/commit/46be0980da2cf23edd0e507a4937cb46e31f75dd))
- **post** String or list for post - ([41612a3](https://github.com/noirbizarre/over/commit/41612a3e9a1e6e5ce74878c9a011bc56c9e9be36))
- **release** Publish AUR and Homebrew packages for over - ([db5363d](https://github.com/noirbizarre/over/commit/db5363d99ff665847617627c46ebc884334fece6))
- **status** Surface git-exclude drift and tracked-path conflicts ([#155](https://github.com/noirbizarre/over/issues/155)) - ([accf654](https://github.com/noirbizarre/over/commit/accf654d68c06d0902e81a6310459b4348a647b5))
- **status** Derive overlay status from the DesiredTree/Plan model ([#119](https://github.com/noirbizarre/over/issues/119)) - ([f2a6782](https://github.com/noirbizarre/over/commit/f2a67820e16c3088dd5316687ca973469582195e))
- **sync** Add bidirectional synchronization for checkout-materialized overlays ([#121](https://github.com/noirbizarre/over/issues/121)) - ([fe5273b](https://github.com/noirbizarre/over/commit/fe5273b0e08227f123c9442d713c5ee0110acf7f))
- **templates** Expose machine info as {{ machine.* }} template variables ([#114](https://github.com/noirbizarre/over/issues/114)) - ([9aac1f4](https://github.com/noirbizarre/over/commit/9aac1f4b282767a0c884fa2ac1b760a822107f4e))
- **unapply** Add over unapply to remove an overlay's own entries ([#123](https://github.com/noirbizarre/over/issues/123)) - ([e96f704](https://github.com/noirbizarre/over/commit/e96f704d79787cb45aa1f71c5c55b7b8bc94687a))
- **utils** Find common suffix - ([7b9a628](https://github.com/noirbizarre/over/commit/7b9a628c874aa6c340eeb896d74f0fb020a7962b))
- **winget** Add `winget` install backend - ([1fabcfa](https://github.com/noirbizarre/over/commit/1fabcfa0cda21b8509e15187c57bf76326e69d79))
- **xdg** Add XDG state/cache layout and persistence boundary ([#115](https://github.com/noirbizarre/over/issues/115)) - ([916948f](https://github.com/noirbizarre/over/commit/916948f0bf7d3bc1749bae97a7f75d27141fd52d))
- Add structured error handling with tracing ([#68](https://github.com/noirbizarre/over/issues/68)) - ([b3c3b54](https://github.com/noirbizarre/over/commit/b3c3b541de9a1dd34c0d0ea71923100dafb1cb9e))
- Add symlink management via .link.(toml|yaml) files ([#41](https://github.com/noirbizarre/over/issues/41)) - ([6f72c2b](https://github.com/noirbizarre/over/commit/6f72c2b305eb127b980add431f64d8ddcaa09972))
- Add and link dir - ([108a27c](https://github.com/noirbizarre/over/commit/108a27ccd987ee1c059e550919941d6d9fcad255))
- Handle link conflict - ([6fc6cd5](https://github.com/noirbizarre/over/commit/6fc6cd5809ecf69c38a5c935d963c489ea5b4e02))
- Nesting - ([6d4a21b](https://github.com/noirbizarre/over/commit/6d4a21bbdd25bd0fda0de6582d1e07bf5bdeb1ed))

### 🐛 Bug Fixes

- **ci** Pin prek to the musl Linux asset in mise.lock - ([c0f5e03](https://github.com/noirbizarre/over/commit/c0f5e032385bdd16bdf5598b2a96a213a6540f4b))
- **ci** Make tests cross-platform compatible for Windows ([#39](https://github.com/noirbizarre/over/issues/39)) - ([a7ee42b](https://github.com/noirbizarre/over/commit/a7ee42b825c26e20623c6971fcd803a384d68e83))
- **cli** Propagate repo.overlays() error in over log instead of swallowing it - ([8a34898](https://github.com/noirbizarre/over/commit/8a34898018e334206ca5023cf9aeb6d89270cf5f))
- **cli** Correct stale git over mount reference to over git mount - ([51e7676](https://github.com/noirbizarre/over/commit/51e76769077037c39c59719fc98d7971a6bf45aa))
- **cli** Route list --tree output through ui:: instead of print! - ([69879b0](https://github.com/noirbizarre/over/commit/69879b08eeca7218e917b5d38979e23ab49f4b43))
- **cli** Make the `home` expected for sub commands only - ([8c75ca6](https://github.com/noirbizarre/over/commit/8c75ca6a76aac8160ee802709e9092e8312815aa))
- **dependencies** Fix wrong circular dependencies resolution on multiple occurrence of transitive dependency - ([9d43762](https://github.com/noirbizarre/over/commit/9d4376262245dd6188adbdd908a53ff4f5fdb7b5))
- **git** Adapt to git2 0.21 API and align git2_credentials - ([8cb9f14](https://github.com/noirbizarre/over/commit/8cb9f1414ae4029f27ddaf8126dd9e31ebd3652d))
- **git** Set `over.overlay` config when cloning repository - ([d11217c](https://github.com/noirbizarre/over/commit/d11217c36a76873348ae81014fc416522c83a51f))
- **git** Support root level git repository in config - ([b30b693](https://github.com/noirbizarre/over/commit/b30b69399cee9ac2a93c6c0fb64e8f34a3a0a3ce))
- **git-exclude** Skip bare enclosing repositories instead of erroring - ([f983198](https://github.com/noirbizarre/over/commit/f983198fbfba2857891e521c4beefe6746214051))
- **lint** Resolve clippy manual-checked-ops and useless-borrows warnings - ([f9beb35](https://github.com/noirbizarre/over/commit/f9beb35e3a90d4b84792218995b6a371c5d0cdbb))
- **lint** Resolve clippy warnings, TOML formatting, and trailing whitespace ([#67](https://github.com/noirbizarre/over/issues/67)) - ([f8f107e](https://github.com/noirbizarre/over/commit/f8f107e8513ddf5ff8a7bd8676bde166b671c58a))
- **materialize** Disable checkout content filters for virtual checkouts - ([3d4b533](https://github.com/noirbizarre/over/commit/3d4b5338e52b26833a91e37d574daff0d3086d2b))
- **new** Ignore target if it is the default target - ([d4a2b6f](https://github.com/noirbizarre/over/commit/d4a2b6f608fa11399a39d6c0c555b3edbbe81935))
- **overlay** Skip badly formatted files with warning ([#40](https://github.com/noirbizarre/over/issues/40)) - ([527d839](https://github.com/noirbizarre/over/commit/527d83957c1ae496de061e5fac6addd1e3394440))
- **overlays** Propagate root config parse errors instead of silencing them - ([d1aa7ec](https://github.com/noirbizarre/over/commit/d1aa7ec9c8af04fff4d813ad9677a16f9ad4460a))
- **status** Treat declared git repositories as provisioned resources ([#140](https://github.com/noirbizarre/over/issues/140)) ([#143](https://github.com/noirbizarre/over/issues/143)) - ([8dcd96a](https://github.com/noirbizarre/over/commit/8dcd96af4e67459bb77306a6df54dde4a5572838))
- **sync** Apply virtual checkout fast-forwards by writing changed blobs directly - ([1757ceb](https://github.com/noirbizarre/over/commit/1757ceb842f8c7d673cc712ee9231760f3bf80b1))
- **test** Make git_over_mount_debug_output robust to platform TTY behavior - ([a766223](https://github.com/noirbizarre/over/commit/a766223c5f1f455074b4c47904835e4702224cd4))
- **windows** Resolve 16 Windows-only test failures - ([4ed7c6d](https://github.com/noirbizarre/over/commit/4ed7c6d725c79cbbfc7cdde371ee586ccda0e6a2))
- Wrap synchronous WalkDir traversals in spawn_blocking - ([5aa9de6](https://github.com/noirbizarre/over/commit/5aa9de633cbd705281ecc5a09ba053706971867e))
- Add missing error context to target-file fs I/O - ([a7cf02d](https://github.com/noirbizarre/over/commit/a7cf02d7138f887239c3129d8705d7b5b8125f05))
- Lots of fixes - ([415fee5](https://github.com/noirbizarre/over/commit/415fee5c1ea88837fb261867830a7c2b11aa75f9))
- Improve output - ([c81ee27](https://github.com/noirbizarre/over/commit/c81ee2713c78956a5c5e3ed2b4f2cb3dc73d1402))
- Improve output - ([539a11e](https://github.com/noirbizarre/over/commit/539a11e72690f0a057d2d09dade0bf360e22425f))
- Improve output - ([9fc92a2](https://github.com/noirbizarre/over/commit/9fc92a299f6eae0fc9f4feb5794f9f9556ef1ca7))

### ⚡ Performance

- **docker** Optimize build time with cargo-chef and native arm64 runners ([#46](https://github.com/noirbizarre/over/issues/46)) - ([c198321](https://github.com/noirbizarre/over/commit/c1983219e69fb921a090b2b2341d1eadc87527f0))

### 🔨 Refactor

- **actions/git** Disambiguate local config module from extern crate - ([44a4617](https://github.com/noirbizarre/over/commit/44a461787f9685297258878800550fccf25b7bd9))
- **apply** Use `root` instead of `target` - ([dd2db23](https://github.com/noirbizarre/over/commit/dd2db234937ab66187dbef8340721d26e2315239))
- **cli** Reuse common::expand_tilde in new, drop avoidable unwrap - ([66ca375](https://github.com/noirbizarre/over/commit/66ca37571d85a34cb85162692e10b68e5cb5bb59))
- **cli** Merge git-over into over as a git subcommand group ([#150](https://github.com/noirbizarre/over/issues/150)) - ([195f9a5](https://github.com/noirbizarre/over/commit/195f9a580b1fbec3294ff8cf06e54ee06ce287f3))
- **cli** Migrate println! debug output to tracing::debug! - ([7cd1de6](https://github.com/noirbizarre/over/commit/7cd1de688c847aa5bb4f3948f4171853ef2a60a3))
- **status,diff** Unify Report predicate naming to needs_attention - ([2b7b7da](https://github.com/noirbizarre/over/commit/2b7b7dafe97c11c2488f8d90cef2ce72dde06c96))
- **templates** Centralize MiniJinja template environment ([#71](https://github.com/noirbizarre/over/issues/71)) - ([b17a2e4](https://github.com/noirbizarre/over/commit/b17a2e4f42bf69f53fcb3bc70d72bd2f50ff4608))
- **templates** Use `minijinja` instead of `tera` - ([af595d0](https://github.com/noirbizarre/over/commit/af595d04530768c44aa44c3d0b9fe5b2b9add62c))
- **ui** Route all user-facing output through ui::info/ui::warn - ([3058865](https://github.com/noirbizarre/over/commit/3058865ab7dd9c12da6833f07bb21e467509bf43))
- **yaml** Migrate from serde_yml to noyalib - ([6d9857a](https://github.com/noirbizarre/over/commit/6d9857a40358981649f766e3ed85a3282b30bce6))
- Resolve dead commented-out code - ([4290b46](https://github.com/noirbizarre/over/commit/4290b46bb662d2d806dc857faf59ce3dd59746ee))
- Fix code consistency, clippy warnings, and documentation ([#54](https://github.com/noirbizarre/over/issues/54)) - ([432ef96](https://github.com/noirbizarre/over/commit/432ef965883d201f97458991881bb0c48e054504))
- Big cleanup - ([984161e](https://github.com/noirbizarre/over/commit/984161e9503cb826991c73eec0f60874f488bbab))

### 📚 Documentation

- **AGENTS** Add AGENTS.md - ([911f064](https://github.com/noirbizarre/over/commit/911f064411de1c6236f2d800da4cb28d0c46883f))
- **adr** Clarify ADR-002's no-built-in-history claim isn't stale - ([a3f5c06](https://github.com/noirbizarre/over/commit/a3f5c06fd185dd46f56cbc84dfbe3b23cdf0779b))
- **agents** Update materialize/ module description to list all backends - ([a04c8a1](https://github.com/noirbizarre/over/commit/a04c8a1b3c6ac9da4e3411eedb4858ed8e66b51f))
- **agents** Fix stale src layout table (commit/doctor/git_exclude/utils.rs) - ([fe95a9e](https://github.com/noirbizarre/over/commit/fe95a9e494fc2f32c3cf6b991c4ce87c4944be0b))
- **agents** Add missing modules to Layout tree - ([dfcfb7b](https://github.com/noirbizarre/over/commit/dfcfb7bdc442758cebf05ae7aa8b1191708dec22))
- **agents** Expand prek hooks description to include all checks - ([54836ab](https://github.com/noirbizarre/over/commit/54836ab0cc75220664638423e9b6c49ce8377f58))
- **agents** Remove reference to nonexistent Expect type alias - ([2e8caa6](https://github.com/noirbizarre/over/commit/2e8caa67b101a288ca98dde641ea46e3380b498b))
- **cargo** Fix grammar in package description - ([75f4ec7](https://github.com/noirbizarre/over/commit/75f4ec75979089ed1cf6a068ecdcadba760f2b8a))
- **configuration** Correct Partial Files target templating description - ([d9c3170](https://github.com/noirbizarre/over/commit/d9c317021f168c51d670e809c4c26e65806ae5b6))
- **configuration** Document the checkout materialization value - ([b57c70f](https://github.com/noirbizarre/over/commit/b57c70f389d56303fe8b4c718d5ecbe16241509d))
- **configuration** Add over commit to default overlay selection list - ([e99e6f9](https://github.com/noirbizarre/over/commit/e99e6f91f7d1ab182a0d2dd72c944ce75e7c73f3))
- **desired** Fix stale EntryKind reachability claim - ([168fd42](https://github.com/noirbizarre/over/commit/168fd425e787bca7e30c51038870bff808487347))
- **doctor** Explain why default_overlay/--all don't apply to over doctor - ([95adf35](https://github.com/noirbizarre/over/commit/95adf35be4fe4d16a2302839e12ba735ceca94bf))
- **exec** Document the Ctx/&Ctx/&Context parameter convention - ([d17dbdc](https://github.com/noirbizarre/over/commit/d17dbdc4edfd20e8ae3bcb0fc137b736a66512fd))
- **install-config** Fix broken archlinux Platform Sections example - ([e2e4c01](https://github.com/noirbizarre/over/commit/e2e4c01abb2e47443603646dc6e54c6567da4c2f))
- **logo** Add an inital logo ([#44](https://github.com/noirbizarre/over/issues/44)) - ([c75d38e](https://github.com/noirbizarre/over/commit/c75d38e849e87b5d5e8d2fe82881410231269eab))
- **overlays** Fix Repository::get doc comment terminology - ([47547d7](https://github.com/noirbizarre/over/commit/47547d725ef4b3dacbd92f8b93fc33f16623f3f3))
- **plan** Align Operation::Deferred doc with its own Display impl - ([15bb102](https://github.com/noirbizarre/over/commit/15bb102b30b61b94244c8bc36f9d41070bf24055))
- **readme** List over diff, sync, and unapply commands - ([a9a426e](https://github.com/noirbizarre/over/commit/a9a426e0029218b22c607b4ff3abfc5225bdef5d))
- **readme** Change logo size ([#104](https://github.com/noirbizarre/over/issues/104)) - ([354b0d0](https://github.com/noirbizarre/over/commit/354b0d0b3d17fa1bb77ac116964804cba328f577))
- **readme** Remove outdated TBD note - ([0e19dd4](https://github.com/noirbizarre/over/commit/0e19dd49264ca99d869b3bb8199f879d5777898f))
- **readme** Clarify install execution order and add Windows manager - ([68267b6](https://github.com/noirbizarre/over/commit/68267b6f731d044c4a911e04d8eac7084ee6d367))
- **readme** Standardize project identity as overlay manager - ([05ee5d2](https://github.com/noirbizarre/over/commit/05ee5d2bf4b9ef1a594c2b17ccf459d8c1476df3))
- **readme** Add command reference table for all CLI commands - ([03db186](https://github.com/noirbizarre/over/commit/03db186d43aa4871b4e36df3b1a41f6b81e9a22c))
- **readme** Add winget to supported managers list and examples - ([e524363](https://github.com/noirbizarre/over/commit/e52436394c92336d817bd31c4df4b06f27d8bb9e))
- **readme** Update Windows section to reflect actual winget support - ([524333f](https://github.com/noirbizarre/over/commit/524333fc2b472d54ea1fe469dd83ffca4f16c327))
- **usage** Document the over status taxonomy - ([cade0d2](https://github.com/noirbizarre/over/commit/cade0d28ad9e195bc7f7b719a91cf75dab8f01bf))
- **usage** Mention the structured plan preview in over apply - ([5f7f3e6](https://github.com/noirbizarre/over/commit/5f7f3e6ecca88b7104c7b5e129cbc347e6be2b4e))
- **usage** Fix over apply's described execution order - ([4de4aff](https://github.com/noirbizarre/over/commit/4de4affa6802d2a9be92d14972fc38cdf0a84afd))
- **usage** Document over status full CLI synopsis - ([58eab28](https://github.com/noirbizarre/over/commit/58eab28507c03eb724a5112bcebbca2ad74ce459))
- Add installation, quickstart, layout examples, and a demo video ([#162](https://github.com/noirbizarre/over/issues/162)) - ([0690f58](https://github.com/noirbizarre/over/commit/0690f587ccd4b280df875948b1962751f9424cf7))
- Fix minor doc gaps (machine.* context, backtick, nextest/lib.rs wording) - ([2475573](https://github.com/noirbizarre/over/commit/247557309f0cb627c37677667787b29ce2631f2a))
- Fix stale git over mount reference in ADR-002 - ([ba6e27b](https://github.com/noirbizarre/over/commit/ba6e27b30f4d1b8dbe277895e38b684f4e8dc83a))
- Add missing over doctor/commit/log to README commands table - ([9bb9ced](https://github.com/noirbizarre/over/commit/9bb9ced3e6ec54a0619534facca2a50b2d3a7437))
- Sweep stale #110-pending rustdoc comments - ([f3b61dd](https://github.com/noirbizarre/over/commit/f3b61dd74f9f5ffab025402d8e74979d13d7ee70))
- Add usage/configuration reference pages and ten ADRs - ([5a0f913](https://github.com/noirbizarre/over/commit/5a0f9131c28246cbcced15a29d8620d98e2babd3))

### 🧪 Tests

- **cli** Disable commit.gpgsign in git fixture commits ([#159](https://github.com/noirbizarre/over/issues/159)) - ([bd99c74](https://github.com/noirbizarre/over/commit/bd99c749bef7a5ed708bc2392470e8a7500f11e9))
- **cli** Collapse near-duplicate debug_output tests into rstest cases - ([6a3e785](https://github.com/noirbizarre/over/commit/6a3e7853c37feb57ae78acce7714fea463377d66))
- **cli** Improve patch coverage for tracing debug output and no-uses - ([200840f](https://github.com/noirbizarre/over/commit/200840f4a64f64e408c0aa342500d708b15c8796))
- **exec** Adopt rstest for Context::builder flag-combination tests - ([de81068](https://github.com/noirbizarre/over/commit/de81068f3894a2e5102e325a4410714714d52018))
- **git** Cover git2 0.21 Result-based branches touched by the API fix - ([c2e88aa](https://github.com/noirbizarre/over/commit/c2e88aa1ca3f2510101dcba8416f6eea2024a4d2))
- Rename test_* functions to sentence-style names (batch 3/3) - ([2df3e9e](https://github.com/noirbizarre/over/commit/2df3e9ea0c0262a8000be00e060131ebca94d25e))
- Rename test_* functions to sentence-style names (batch 2/3) - ([8904593](https://github.com/noirbizarre/over/commit/8904593a65915ec61b435f184fe45276b83e015d))
- Rename test_* functions to sentence-style names (batch 1/3) - ([40d969d](https://github.com/noirbizarre/over/commit/40d969daaeff03e1c51efd9cd34a65c79c426269))
- Isolate $XDG_STATE_HOME across sync/virtual-checkout tests - ([8f8ae2e](https://github.com/noirbizarre/over/commit/8f8ae2e627f63ba15acd88c0823ceb18d52a57e2))
- Cover virtual checkout code paths left untested by the initial patch - ([f8a1e00](https://github.com/noirbizarre/over/commit/f8a1e005581e07943b9f4d8c0ba0ea860e9a183d))
- Raise test coverage above 90% ([#45](https://github.com/noirbizarre/over/issues/45)) - ([5216fd4](https://github.com/noirbizarre/over/commit/5216fd49272b3057d7a7639757b9b1ac4cd53613))
- Add unit tests to improve coverage from 75% to 79% ([#43](https://github.com/noirbizarre/over/issues/43)) - ([70b1937](https://github.com/noirbizarre/over/commit/70b19378c7cf65f582ec80611c19f21b000ed4bc))
- Raise coverage - ([ccd8c92](https://github.com/noirbizarre/over/commit/ccd8c9204b0ba5ba9d3446d592545c5632acdb96))
- More tests - ([581f4cd](https://github.com/noirbizarre/over/commit/581f4cd1c4dc058ea5c818f885037fc89fdee478))
- Add missing test file - ([5927089](https://github.com/noirbizarre/over/commit/5927089ca087122f809e99b641532a11d0f66789))

### 🎨 Style

- **actions** Rename MoveFile/copy_dir_recursive params to source/target - ([6b62ad3](https://github.com/noirbizarre/over/commit/6b62ad39eff5da2c026792ad8d3119129bf37eed))
- **cli** Drop redundant Repository alias in unapply test module - ([ea44988](https://github.com/noirbizarre/over/commit/ea4498883112839469cee86ba5414546dfef14dc))
- **cli** Use imported bail! instead of fully-qualified anyhow::bail! - ([2a66eac](https://github.com/noirbizarre/over/commit/2a66eacfb85b931f93fcf7e10d34dcf728b806ca))
- **cli** Drop redundant doc comments in new.rs Params, use help= consistently - ([d448350](https://github.com/noirbizarre/over/commit/d44835067d27f7d3c89aff8e560c4da7468574b3))
- **lint** Unify summary styling with crate::ui::style, matching doctor - ([d530419](https://github.com/noirbizarre/over/commit/d5304194c735d8a6c1a83d33f7ab14539e168c01))
- **lint** Replace guarded unwrap() with is_none_or in suggest_key - ([374a9fb](https://github.com/noirbizarre/over/commit/374a9fb2a3d67241b2deff8c333c5a98b6e12032))
- Lowercase error messages to match the anyhow convention - ([46b0224](https://github.com/noirbizarre/over/commit/46b0224068c0c6ceb48caf408ae3bbeb312a87da))
- Normalize crate:: import grouping to one path per line - ([f310f40](https://github.com/noirbizarre/over/commit/f310f40c00eb2d6bdf96eca92227972a32e0d19b))
- Standardize on .ok() over let _ = for discarded ui:: writes - ([f7b8b67](https://github.com/noirbizarre/over/commit/f7b8b67b6c676fb509d3911ff99e46f1623c52dd))
- Prefer bail! over return Err(anyhow!()) for guard clauses - ([1ff7a8f](https://github.com/noirbizarre/over/commit/1ff7a8ff6bf42b830e588880f28d9550ab41a3f5))
- Standardize on anyhow::Context as _ import alias - ([3029cb2](https://github.com/noirbizarre/over/commit/3029cb28a2b759dacd029bb934458f75855f489d))
- Standardize anyhow::Context aliasing to Context as _ - ([725bf10](https://github.com/noirbizarre/over/commit/725bf105f67bb9b951155bf73a9c3284053c4e1d))
- Group std::sync::LazyLock with the rest of the std imports - ([e75d690](https://github.com/noirbizarre/over/commit/e75d690156e7a6ec393f5ad689c30ff84c71052d))
- Fix import grouping order (std, external, crate) - ([c7c962d](https://github.com/noirbizarre/over/commit/c7c962d8a5d7f0ef8e787ddecb26c9c4ceac3145))
- Format and lint - ([9c0a349](https://github.com/noirbizarre/over/commit/9c0a349eb34a9595dd1142ca354fd89ebda5be32))

### 🏗️ Build

- **deps** Bump minijinja from 2.24.0 to 3.0.0 ([#170](https://github.com/noirbizarre/over/issues/170)) - ([0939f28](https://github.com/noirbizarre/over/commit/0939f2843b7eeb6c5dc5578eb39d121e49b90973))
- **deps** Bump the rust-dependencies group with 2 updates ([#168](https://github.com/noirbizarre/over/issues/168)) - ([a3d194f](https://github.com/noirbizarre/over/commit/a3d194f91536bfa787dbc89df0d5484bab8b53ff))
- **deps** Bump noyalib from 0.0.54 to 0.0.57 ([#169](https://github.com/noirbizarre/over/issues/169)) - ([7fcda8c](https://github.com/noirbizarre/over/commit/7fcda8c0ee60733ce21fe5363eecba1dbfe1c474))
- **deps** Bump jdx/mise-action from 4 to 5 in the actions group ([#167](https://github.com/noirbizarre/over/issues/167)) - ([169ec28](https://github.com/noirbizarre/over/commit/169ec287bb79b61867ff76ae724a9a9be45b2407))
- **deps** Bump the rust-dependencies group with 2 updates ([#165](https://github.com/noirbizarre/over/issues/165)) - ([8c1e0c9](https://github.com/noirbizarre/over/commit/8c1e0c99f2721ea11d24034d3b3ec836dc43cd2e))
- **deps** Bump noyalib from 0.0.51 to 0.0.54 ([#166](https://github.com/noirbizarre/over/issues/166)) - ([c04aeb6](https://github.com/noirbizarre/over/commit/c04aeb616a5b062ce475b5ff26ce16de85019fae))
- **deps** Bump config from 0.15.25 to 0.15.26 in the rust-dependencies group ([#163](https://github.com/noirbizarre/over/issues/163)) - ([b3160f6](https://github.com/noirbizarre/over/commit/b3160f6e4bf14f13da8a85423e3275e3ccc7061d))
- **deps** Bump noyalib from 0.0.44 to 0.0.51 ([#164](https://github.com/noirbizarre/over/issues/164)) - ([cc63c2c](https://github.com/noirbizarre/over/commit/cc63c2c45ac887dc41b96b4bc30a7e15f44b694e))
- **deps** Bump the rust-dependencies group with 3 updates ([#153](https://github.com/noirbizarre/over/issues/153)) - ([fc3a83f](https://github.com/noirbizarre/over/commit/fc3a83f1ff5f019c7a89ad3ace8c7c890108ac6b))
- **deps** Bump noyalib from 0.0.43 to 0.0.44 ([#154](https://github.com/noirbizarre/over/issues/154)) - ([2bb2d55](https://github.com/noirbizarre/over/commit/2bb2d559cb0856597bbcd264c9012f9ba2f9f10f))
- **deps** Bump dirs from 6.0.0 to 7.0.0 ([#137](https://github.com/noirbizarre/over/issues/137)) - ([12ab765](https://github.com/noirbizarre/over/commit/12ab7654a1df05eee8e785aa1e688061e08bb1f8))
- **deps** Bump noyalib from 0.0.30 to 0.0.43 ([#138](https://github.com/noirbizarre/over/issues/138)) - ([0c9507e](https://github.com/noirbizarre/over/commit/0c9507e1d45e9ef8042daab79f889c2ada1c8eeb))
- **deps** Bump rstest from 0.26.1 to 0.27.0 ([#139](https://github.com/noirbizarre/over/issues/139)) - ([ff2e6e2](https://github.com/noirbizarre/over/commit/ff2e6e2b9918ce1b55c34a0491d478a167f9a25c))
- **deps** Bump noyalib from 0.0.28 to 0.0.30 ([#122](https://github.com/noirbizarre/over/issues/122)) - ([b1fd043](https://github.com/noirbizarre/over/commit/b1fd043b54f47c7b28e16cb3c9f066e0018c1832))
- **deps** Bump which from 8.0.5 to 8.0.6 in the rust-dependencies group ([#106](https://github.com/noirbizarre/over/issues/106)) - ([dc20c7e](https://github.com/noirbizarre/over/commit/dc20c7e64a73cfc477dc3e9f7a53492adb273334))
- **deps** Bump the rust-dependencies group with 9 updates ([#101](https://github.com/noirbizarre/over/issues/101)) - ([3c945a5](https://github.com/noirbizarre/over/commit/3c945a59e24a4a7ed38042274c65df7770ed8dcd))
- **deps** Bump noyalib from 0.0.24 to 0.0.28 ([#102](https://github.com/noirbizarre/over/issues/102)) - ([a7e7fdb](https://github.com/noirbizarre/over/commit/a7e7fdb269f9b916e9965b315d08de97fc605e69))
- **deps** Bump git2 from 0.20.4 to 0.21.0 - ([a702283](https://github.com/noirbizarre/over/commit/a70228303e803ef4e94a50624655c8e8ceb5e53d))
- **deps** Bump minijinja from 2.20.0 to 2.24.0 ([#96](https://github.com/noirbizarre/over/issues/96)) - ([5a15abf](https://github.com/noirbizarre/over/commit/5a15abf36c7c9fbcb5011c71638439dd25f34298))
- **deps** Bump futures from 0.3.32 to 0.3.34 ([#97](https://github.com/noirbizarre/over/issues/97)) - ([f1a71a8](https://github.com/noirbizarre/over/commit/f1a71a89450e6b5ace882b7130551bde1188d8d9))
- **deps** Bump anyhow from 1.0.102 to 1.0.104 ([#94](https://github.com/noirbizarre/over/issues/94)) - ([a357718](https://github.com/noirbizarre/over/commit/a357718f9ba9607fe7a2a4878e25d51c29e39065))
- **deps** Bump docker/setup-buildx-action from 3 to 4 in the actions group ([#99](https://github.com/noirbizarre/over/issues/99)) - ([3b1f681](https://github.com/noirbizarre/over/commit/3b1f681cada7b0467c3fbe67603a873bf24fe2e2))
- **deps** Bump the actions group with 6 updates ([#91](https://github.com/noirbizarre/over/issues/91)) - ([29e3196](https://github.com/noirbizarre/over/commit/29e31965c8eebc47496469de5df9872e5f72730b))
- **deps** Bump libz-sys from 1.1.28 to 1.1.29 ([#90](https://github.com/noirbizarre/over/issues/90)) - ([672fe3d](https://github.com/noirbizarre/over/commit/672fe3d7d14be71ae8061dfd9a0f14f96b811ed7))
- **deps** Bump console from 0.16.3 to 0.16.4 ([#88](https://github.com/noirbizarre/over/issues/88)) - ([a461d40](https://github.com/noirbizarre/over/commit/a461d408f6f49425e19ac21a1709014bc35a23ac))
- **deps** Bump globset from 0.4.18 to 0.4.20 ([#86](https://github.com/noirbizarre/over/issues/86)) - ([ac74517](https://github.com/noirbizarre/over/commit/ac74517ffbb6ff015a193fb5ef4a407bc2d08536))
- **deps** Bump async-trait from 0.1.89 to 0.1.92 ([#87](https://github.com/noirbizarre/over/issues/87)) - ([5e7f836](https://github.com/noirbizarre/over/commit/5e7f836da9d4a07ca43bc8026653f167beead6fe))
- **deps** Bump minijinja from 2.19.0 to 2.20.0 ([#82](https://github.com/noirbizarre/over/issues/82)) - ([f392d57](https://github.com/noirbizarre/over/commit/f392d574f44c9aa2ab218b3801a3398ef6e93e83))
- **deps** Bump tokio from 1.51.1 to 1.52.3 ([#79](https://github.com/noirbizarre/over/issues/79)) - ([70382e1](https://github.com/noirbizarre/over/commit/70382e12c6941bdd4a445f640e65d2daf257473e))
- **deps** Bump assert_cmd from 2.2.0 to 2.2.2 ([#81](https://github.com/noirbizarre/over/issues/81)) - ([6f0af24](https://github.com/noirbizarre/over/commit/6f0af24d461227a97155d4f5ed8e9e40ffe2e38e))
- **deps** Bump clap_complete from 4.6.1 to 4.6.5 ([#80](https://github.com/noirbizarre/over/issues/80)) - ([aebe9b1](https://github.com/noirbizarre/over/commit/aebe9b15c827a8d94e6b86e8b0913f8d52c6a05a))
- **deps** Bump clap from 4.6.0 to 4.6.1 ([#73](https://github.com/noirbizarre/over/issues/73)) - ([bdbf512](https://github.com/noirbizarre/over/commit/bdbf512b3b7824d6148a478571d39eb112aa2f20))
- **deps** Bump tokio from 1.50.0 to 1.51.0 ([#52](https://github.com/noirbizarre/over/issues/52)) - ([3979c1a](https://github.com/noirbizarre/over/commit/3979c1a988c248df9429f5f3887594c14ea342eb))
- **deps** Bump minijinja from 2.18.0 to 2.19.0 ([#49](https://github.com/noirbizarre/over/issues/49)) - ([9612eb4](https://github.com/noirbizarre/over/commit/9612eb42da38b69817c2e70719e5e86f1b734b21))
- **deps** Bump rstest from 0.25.0 to 0.26.1 ([#50](https://github.com/noirbizarre/over/issues/50)) - ([8625c3e](https://github.com/noirbizarre/over/commit/8625c3e0c10efcaf5e2e91faaa7938e1dbc9cee6))
- **deps** Bump config from 0.15.21 to 0.15.22 ([#51](https://github.com/noirbizarre/over/issues/51)) - ([0ae1275](https://github.com/noirbizarre/over/commit/0ae127593e2e5cfbd8fb579a4e5eebf0db26a4d4))
- **deps** Bump libz-sys from 1.1.25 to 1.1.28 ([#53](https://github.com/noirbizarre/over/issues/53)) - ([3424a6e](https://github.com/noirbizarre/over/commit/3424a6e61158b2dab08e9a3139501b9bc2a8e2da))
- **deps** Update all dependencies - ([806a144](https://github.com/noirbizarre/over/commit/806a144f837f206c60c456dd49ae4fb8eef50164))
- **deps** Bump async-trait from 0.1.57 to 0.1.88 ([#24](https://github.com/noirbizarre/over/issues/24)) - ([d1efd45](https://github.com/noirbizarre/over/commit/d1efd456054c2dfcf8a363c8dc751d039e944512))
- **deps** Bump which from 7.0.2 to 7.0.3 ([#25](https://github.com/noirbizarre/over/issues/25)) - ([e57a08f](https://github.com/noirbizarre/over/commit/e57a08f4aa811f1b35e0615686a97ea717d8c2c1))
- **deps** Bump config from 0.15.8 to 0.15.11 ([#26](https://github.com/noirbizarre/over/issues/26)) - ([9f2e2be](https://github.com/noirbizarre/over/commit/9f2e2beed66b67147d71b21ae2045c8f066c8372))
- **deps** Bump futures from 0.3.24 to 0.3.31 ([#27](https://github.com/noirbizarre/over/issues/27)) - ([596b571](https://github.com/noirbizarre/over/commit/596b57146a8f07863994e6eae7d5a843d02b33c2))
- **deps** Bump tokio from 1.43.0 to 1.44.2 ([#28](https://github.com/noirbizarre/over/issues/28)) - ([a28387b](https://github.com/noirbizarre/over/commit/a28387b0602c05e627387bdf2a743e8b8f526828))
- **deps** Bump clap from 4.5.30 to 4.5.37 ([#19](https://github.com/noirbizarre/over/issues/19)) - ([a2b9870](https://github.com/noirbizarre/over/commit/a2b98708c2e0003ce3a49deb403086262a4cf227))
- **deps** Bump anyhow from 1.0.64 to 1.0.98 ([#20](https://github.com/noirbizarre/over/issues/20)) - ([19ae10e](https://github.com/noirbizarre/over/commit/19ae10e35bb3de7ea0c4f9430a7f7557e82f251e))
- **deps** Bump globset from 0.4.9 to 0.4.13 ([#21](https://github.com/noirbizarre/over/issues/21)) - ([41945ab](https://github.com/noirbizarre/over/commit/41945abdb9c3579864a70b5b3a08e010b88a2080))
- **deps** Bump thiserror from 2.0.11 to 2.0.12 ([#22](https://github.com/noirbizarre/over/issues/22)) - ([06531dd](https://github.com/noirbizarre/over/commit/06531dd458a0409ce6d038b9edd0ba85da5a224d))
- **deps** Bump console from 0.15.1 to 0.15.11 ([#23](https://github.com/noirbizarre/over/issues/23)) - ([fec9e35](https://github.com/noirbizarre/over/commit/fec9e357c0af2e2b08fc110f021502f7a65b2d9f))
- **install** Add just install task - ([524eca3](https://github.com/noirbizarre/over/commit/524eca37436bb412e7617859cd6b8e40afaaeea0))
- **just** Install tools and added coverage - ([ba00be6](https://github.com/noirbizarre/over/commit/ba00be60e99a700dcfc2ee894de43c1583fc5856))
- **release** Fix for publication - ([1557cc7](https://github.com/noirbizarre/over/commit/1557cc75fc414611333c7f247fce4105dbd82c1e))
- Use `mise` instead of `just` as build tool - ([e2c1cf9](https://github.com/noirbizarre/over/commit/e2c1cf96f3e80610f45e5a9e91cf393aa5c2aedb))
- Basic justfile - ([ecd50f6](https://github.com/noirbizarre/over/commit/ecd50f6bcf30f35d526892720a034f0830842a5f))

### 🔧 CI

- **codecov** Remove old config file - ([ccb7ff2](https://github.com/noirbizarre/over/commit/ccb7ff2f2cda416ec2141948ab4938f159647c39))
- **codecov** Tune codecov config ([#84](https://github.com/noirbizarre/over/issues/84)) - ([e1be00e](https://github.com/noirbizarre/over/commit/e1be00ed143e262c8686d907a8ff7ad9634b6805))
- **dependabot** Update actions using dependabot ([#85](https://github.com/noirbizarre/over/issues/85)) - ([3eb762e](https://github.com/noirbizarre/over/commit/3eb762e244ba6934d7b1307727747f5135831b14))
- **docs** Fix broken docs build and gate deployment to PRs vs main ([#105](https://github.com/noirbizarre/over/issues/105)) - ([efbf1e2](https://github.com/noirbizarre/over/commit/efbf1e221d2f50b44c1f44eacafcffae9723b5ee))
- **junit** Add junit tests upload to codecov ([#69](https://github.com/noirbizarre/over/issues/69)) - ([d2208c0](https://github.com/noirbizarre/over/commit/d2208c007b85ea5c16b4000895d0a672aa0cf804))
- **pre-commit** Use `prek` instead of `pre-commit` - ([9c77e4b](https://github.com/noirbizarre/over/commit/9c77e4b3636e3e0e481a747a3d80ae040ffb7ccc))
- **pre-commit** Add `cargo fmt` and `cargo clippy` checks - ([79348b5](https://github.com/noirbizarre/over/commit/79348b5458c321c0e892ddca2856f287b859b692))
- **pre-commit** Add initial pre-commit config - ([7a0260c](https://github.com/noirbizarre/over/commit/7a0260c77e529876ad080538a487eff8474d952b))
- **test** Add initial CI testing ([#7](https://github.com/noirbizarre/over/issues/7)) - ([53d706a](https://github.com/noirbizarre/over/commit/53d706af84ec60e49ad409dba976d9dbb1e897fd))
- **windows** Fail the CI job when tests fail on Windows - ([9eed298](https://github.com/noirbizarre/over/commit/9eed2982cf5d1afb9a213ea44ff8e6bc76c00f97))
- Regenerate mise.lock with cross-platform entries for the template's new tools - ([601afc0](https://github.com/noirbizarre/over/commit/601afc08b56416a56c08960355dd95006e34e935))

### 🧹 Chores

- **actions** Remove unreferenced systemd.rs, document templates.rs scaffolding - ([141d132](https://github.com/noirbizarre/over/commit/141d132e0f512b6c2259388caae6a99716816bb6))
- **docs** Remove the unused Zola site skeleton in favour of Zensical - ([98244bf](https://github.com/noirbizarre/over/commit/98244bf1d6b8fb16195602ad9635a302fbdd648e))
- **git** Make Cargo.lock binary - ([92c4bb2](https://github.com/noirbizarre/over/commit/92c4bb27e2caa4283d80ea5f21ba7d2a17ff0b2f))
- **style** Use console style instead of owo - ([0a41739](https://github.com/noirbizarre/over/commit/0a417399a8ea7e54b4d4c3d26daf2e4692b7d7a0))
- **template** Drop crates.io publishing and sync rust.tpl ([#161](https://github.com/noirbizarre/over/issues/161)) - ([fefd5fa](https://github.com/noirbizarre/over/commit/fefd5fa2dce9a08ef69081459bb3431e40cba4a1))
- **template** Attach noirbizarre/rust.tpl and resolve the initial merge - ([691b9db](https://github.com/noirbizarre/over/commit/691b9db0f97cb52f6e617dd7e95241d37afca908))
- Add more tests and documentation - ([4f29b14](https://github.com/noirbizarre/over/commit/4f29b1455baa5cf4956397c7a6f1d61c955204e6))
- Remove unused files - ([876107e](https://github.com/noirbizarre/over/commit/876107ea1485b7966a0930a07d9e5d6befa5e510))
- Remove empty `auth` package - ([a16bc21](https://github.com/noirbizarre/over/commit/a16bc2199a8633b01f52ff9e4221c6f317ed0713))
- More debug - ([787ac40](https://github.com/noirbizarre/over/commit/787ac40277727d90b0ca7de15d9c501c0446d740))
- Deps - ([5905733](https://github.com/noirbizarre/over/commit/590573381712699be2afbde36cf279f3b99a2ba8))

### Tpl

- Render rust at main - ([b09f1ce](https://github.com/noirbizarre/over/commit/b09f1ce2109713c66cd0a1d8978f4e6003cd854c))

### Wip

- Deps - ([0467bdc](https://github.com/noirbizarre/over/commit/0467bdc51a8676b0b99418ca21e91c3bf61932bb))
- Wip - ([36d443a](https://github.com/noirbizarre/over/commit/36d443a72d86d1223fcc3c711677b6f80e5c8d27))
- Install - ([c2e3fa6](https://github.com/noirbizarre/over/commit/c2e3fa6adc9b2450aafad1cdb444439052282f01))
- Install - ([9a8a600](https://github.com/noirbizarre/over/commit/9a8a6007b83a2ccc5f84d6b5f937709364bba4f4))

