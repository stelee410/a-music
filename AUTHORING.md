# 曲目开发规范

这份规范说明怎样为 Agent Groovebox 做一首曲子：从构思到一个可以双击打开、可以拿去现场演出的 `.agbsong` 文件。它面向写曲子的 AI Agent 和人。

- [`FORMAT.md`](FORMAT.md) 规定文件里**可以写什么**。
- 本文规定我们**怎么做一首曲子**，以及交付前必须达到的标准。
- 参照实现：[`songs/neon-strut/`](songs/neon-strut/)（《霓虹快步》，funk，降 B 大调），它完全按本文制作。

文中“必须”是硬性要求，不满足不能提交；“应当”是默认做法，偏离时在曲目说明里写明原因。

## 1. 目录与命名

```
songs/
  <slug>.agbsong            交付物：一个文件，提交到 git
  <slug>/
    make_song.py            生成 <slug>.src/song.json 和 form.json
    make_video.py           生成 <slug>.src/visuals/<slug>.mp4
    form.json               曲式和和弦表（由 make_song.py 写出，make_video.py 读取）
    <slug>.src/             源文件夹
      song.json
      cover.svg
      visuals/<slug>.mp4    构建产物，不提交（已在 .gitignore 里）
```

- `slug` 用小写英文和连字符，例如 `neon-strut`。
- 源文件夹必须以 `.src` 结尾，不能叫 `.agbsong`；`.agbsong` 只能是打包后的单个文件。
- 一首曲子一个生成脚本。**不手改 `song.json`**：要改音乐就改 `make_song.py` 再重新生成，这样每个音符都有出处，别的 Agent 也能接着改。
- 脚本只用 Python 标准库；视频脚本另外需要 Pillow 和 ffmpeg。做 3D 粒子或合成采样需要 numpy 时，用仓库根目录的虚拟环境（`python3 -m venv .venv && .venv/bin/pip install numpy pillow`，不提交），并在脚本开头写明。
- 脚本必须是确定性的：固定随机种子，同一份脚本两次运行得到相同的 `song.json`。

## 2. 制作流程

1. **写曲式表**。先在 `make_song.py` 顶部列出段落：id、名字、小节数、这一段要发生什么。音乐、视频、AI 乐手的提示都从这张表来。
2. **写各声部**，生成 `song.json`。
3. **校验**：`agb song validate <slug>.src`。
4. **渲染并检查数字**：`agb song render <slug>.src --out-dir <dir> --stems`，看 `metrics.json`（见 §8）。
5. **做封面**（§6）。
6. **做视频**（§7），然后再运行一次 `make_song.py`，让 `song.json` 里的视频哈希更新。
7. **打包**：`agb song pack <slug>.src --out songs/<slug>.agbsong`。
8. **在 app 里打开**，完整听一遍、看一遍。
9. **跑测试并提交**（§9）。

## 3. `song.json` 的必填内容

| 字段 | 要求 |
|------|------|
| `meta.title` | 中文名加英文名，例如 `霓虹快步 Neon Strut` |
| `meta.artists` | 写明作者；AI 作者写 `kind: "ai"` 和 `model` |
| `meta.description` | 一两句话：风格、调、速度、曲式 |
| `meta.tags`、`meta.license`、`meta.created` | 必填。许可默认 `CC-BY-4.0` |
| `meta.cover` | 必须有封面 |
| `time` | `ppqn: 960`；`bpm`；`meter`；`stepsPerQuarter`：十六分律动用 4，三连音或摇摆用 12；`lengthTicks` 必填，且是整小节 |
| `tuning.key`、`tuning.scale` | 必填。播放器靠它显示当前的调和移调后的调 |
| `seed` | 必填 |
| `sections` | 必须从第 1 小节到最后一小节连续覆盖全曲，不留空、不重叠 |
| `performance` | 现场用的曲子必填，见 §5 |

`requires` 只写 `core`（需要时加 `automation`）。播放器还没实现的特性（总线上的 `fx`、`overlay`、`wavetable`、`pan`；见 FORMAT.md §14）可以写，但只能列在 `uses` 里，而且曲子不能依赖它们才成立：去掉它们之后必须仍然是一首完整的音乐。`agb song validate` 的 `player.skipped` 会列出被跳过的部分，交付时应当为空，或在曲目说明里逐条解释。

## 4. 音乐内容

### 4.1 原创

- 旋律、和声进行的具体写法、歌词必须是原创的。可以写某种风格，不能复刻某一首已有的作品，改了名字也不行。
- 用户点名要某首已有的曲子时，写一首同风格的原创曲，并告诉用户。

### 4.2 段落

每个段落写四项：`id`（英文小写）、`name`（中文）、`fromTick`/`toTick`、`intent`。

`intent` 用一句话写清这一段**发生了什么变化**：谁进来、谁退出、和声去哪里、力度怎么走。AI 乐手即兴时读它，视频按它分镜，人在舞台上也靠它知道走到哪里了。不要写“气氛渐强”这类看不出做法的话。

### 4.3 音轨

播放器的预算是硬限制：**最多 8 轨，每轨最多 4 个 loop，同时发声最多 32 个音**。

- `id` 用英文小写（`drums`、`bass`、`lead`…），`name` 用中文，`role` 写声部职能。
- 鼓和打击乐轨写 `transposable: false`。
- **写定的声部用 clip，每个段落一个 clip**（`atTick` 是段落开头，`lengthTicks` 是段落长度）。这样 AI 乐手可以清掉并改写某一段，而不动别的段落。
- **反复的律动型用 loop**，用 `fromTick`/`toTick` 限定它响的范围。loop 是 AI 乐手最容易在现场替换的东西，适合放打击乐、固定音型。
- 鼓的过门、切分重音、幽灵音需要逐个控制力度时，用 clip 写。
- 同一轨上不要让同一个音高的两个音重叠。

鼓的音高对应（`drum.analog808style`）：

| 音高 | 乐器 | 音高 | 乐器 |
|------|------|------|------|
| 36 | 底鼓 | 46 | 开镲 |
| 35 | 短促底鼓 | 49 / 52 / 55 / 57 | 吊镲 |
| 37 | 鼓边 | 51 / 59 | 叮叮镲 |
| 38 / 40 | 军鼓 | 53 | 镲帽 |
| 39 | 拍手 | 54 | 铃鼓 |
| 42 / 44 | 闭镲 | 56 | 牛铃 |
| 41–50 的其余音 | 通鼓（低到高） | 60 / 61 | 邦戈（高 / 低） |

### 4.4 音色

- 用内置预设：`agb preset search` 列出全部，`agb preset show <id>` 看参数。写成 `"preset": "preset:<引擎>:<类别>:<名字>@v1.0"`。
- 需要微调时在 `params` 里覆盖数值参数（例如 `amp.releaseMs`），不要整套重写。
- 用了别的播放器可能不支持的引擎（采样、波表）必须给 `fallback`，保证这一轨有声音。

### 4.4.1 采样（`sampler.multi`）

播放器能放 WAV 采样：单次播放（`oneShot`）、按住循环（`loop`）、按 `rootPitch` 变调。参照实现：[`songs/chrome-engine/`](songs/chrome-engine/)（《铬色引擎》里的汽车引擎声）。

- 采样放在源文件夹的 `samples/`，单声道 WAV，48 kHz，16 位；每个采样在 `assets` 里写 `kind: "sample"`、`sha256` 和 `license`。
- **来源必须干净**：自己合成的（用 `make_samples.py` 生成，固定种子，提交脚本和生成的 WAV），或者许可明确允许再分发的。不用从别人的作品、影视、游戏里截取的声音。`license.source` 里写清是合成还是录音、出处是什么。
- 音效类的采样轨写 `transposable: false`，并在 `performance.agent.rules` 里列出每个键是什么声音，AI 乐手才不会把它当旋律写。
- 采样不会随速度伸缩。跨小节的长采样（例如两小节的升档）按写定的 `time.bpm` 制作，`performance.bpm` 的范围不要离它太远。
- 要循环的采样必须首尾相接（整数个周期），因为播放器不做循环交叉淡化。

**电吉他**要按“乐器 + 音箱”分开做，参照 [`songs/simulated-heart/`](songs/simulated-heart/)：

- 采样是乐器直接输出的干声，不带失真和箱体。每个音至少两种拨弦力度（用 `velRange` 分层）、每层两遍（用 `roundRobinGroup` 轮换），否则同一个音连弹时听得出是同一段录音。
- 失真、箱体和房间感用音轨的效果器：`amp` 加一个小混响。失真和弦写成真实的几个音（根音、五度、八度），让音箱一起过载；不要做“已经失真好的和弦采样”。
- 主音吉他的长音加揉弦（`vibrato.*`）。

### 4.4.2 插件音色（`plugin.vst3`）

一条轨可以用机器上安装的 VST 3 插件发声（`FORMAT.md` §8.6）。参照实现：[`examples/fm-keys.py`](examples/fm-keys.py)（电钢琴用 Dexed，没装时用内置音色）。

```bash
agb plugin list                      # 本机装了哪些插件，是乐器还是效果器
agb plugin info Dexed                # 这个插件的全部参数：标题、当前值（0–1）和它显示的读数
agb plugin preset Dexed --set "ALGORITHM=0.129" --out ep.vstpreset   # 把调好的声音存成预设文件
AGB_NO_PLUGINS=1 agb song render …   # 按“没装任何插件”渲染：听众没有插件时听到的版本
```

- 先 `agb plugin info <名字>` 看参数标题，再在 `plugin.params` 里按标题写 0–1 的值。参数多的声音存成 `.vstpreset` 放进包里（`assets` 里 `kind: "preset"`），`plugin.preset` 指向它。
- **必须写 `fallback`**，并且两个版本都要过 §8 的交付标准：装了插件渲染一次，`AGB_NO_PLUGINS=1` 再渲染一次，两次都不削波、峰值都在范围内。两种音色响度差得多时，调降级音色自己的参数，不要只照顾一边。
- `uses` 里写 `plugin`。不要写进 `requires`。
- 只用听众能合法取得的插件，优先免费、开源的；`plugin.vendor` 和 `plugin.url` 写清楚去哪里装。不要依赖只有你机器上才有的采样库。
- 插件的声音不保证每次一样，也不保证各版本一样。旋律、节奏这些内容写在音符里，不要指望插件内部的琶音器或音序器。
- 现场演出时 AI 乐手也可以改这条轨的音符；它改不了插件内部的声音。

### 4.4.3 歌声（`voice.chimera`）

一条轨可以唱歌（`FORMAT.md` §8.7）：音色写 `"engine": "voice.chimera"`，每个音符写 `lyric`。

- 一个音一个音节。中文写拼音，想在界面上显示汉字就写 `"我|wo"`；英文多音节词写在第一个音上，后面的音写 `"+"`；拖腔写 `"-"`。
- 先写词再配旋律：一句一个 clip 里的一段，句与句之间留至少一拍休止让它换气。每个音节不短于八分音符。
- 音域按 `body` 选：女声 A3–E5，男声 A2–E4，童声 C4–G5。超出很多会失真。`performance.transpose` 的范围要保证移调后仍在音域里。
- 歌声轨的 `gainDb` 一般在 −3 到 −6，它应当是混音里最靠前的声部；加一个小混响。
- `agb song validate` 不能有 `LYRIC_UNREADABLE`。交付前把歌声轨单独渲染出来（`--stems`）听一遍：字是否清楚只有听才知道。
- 写 `fallback`（一个主音音色），并在 `uses` 里写 `voice`。
- `performance.agent.rules` 里写明这条轨是歌声、用什么语言，AI 乐手才会按规矩写词。

### 4.5 力度、节奏、和声

- 力度是 0–1。重音、普通音、闷音（幽灵音）之间至少差 0.2，听得出层次。
- 人性化用脚本里的固定种子做：力度 ±0.03–0.05，起音 ±3–6 tick。鼓的起音不要偏移。
- 低音声部每小节第一拍应当落在和弦根音上，除非这一段的 `intent` 写明了别的做法。
- 和弦乐器不要同时把音区铺满：同一时刻的和弦音控制在 4 个以内，给贝斯和鼓留位置。全体齐奏的地方最容易超过 32 个音，用三音和弦。
- 结尾必须有交代：落在主和弦上，最后一小节让它响完，`lengthTicks` 包含这一小节。

### 4.6 混音

引擎目前是单声道，没有效果器，平衡只能靠 `gainDb`。

- 每轨设 `gainDb`，`master.gainDb` 一般在 -3 到 -5，`master.limiter` 用 `soft`。
- 交付标准见 §8。

## 5. 现场演出用的曲子

现场演出时，人会在播放中移调、变速，并且通过对话让 AI 乐手改编。文件必须为此做好准备。

- **`performance.transpose` 和 `performance.bpm`** 写出这首曲子还好听的范围。移调后每一轨的音都必须在 MIDI 0–127 之内，低音不能掉到听不清的音区。
- **`performance.agent`** 必填：
  - `brief`：一句话说清风格、调、速度、核心和声。
  - `persona`：这支乐队怎么演奏。
  - `rules`：3–6 条具体、可检查的规则（例如“贝斯每小节第一拍落在根音上”）。
  - `allow`：允许 AI 改什么（`notes`、`tempo`、`transpose`、`fx`）。不想让 AI 动的就不写。
  - `sectionsAreFixed: true`：段落结构不变，AI 只在段落里面改。
- **留一个开放段**：只有节奏组、专门给现场乐手或 AI 即兴的段落，`id` 用 `open`，在 `intent` 里写明。
- **开头要有预备拍**：第一小节用鼓的过门或数拍把乐队带进来，不要第一拍就全体进入。
- **和弦表**写进 `form.json`（每小节的和弦和它落在第几拍），视频可以用它让画面跟着和声变化。

## 6. 封面

- 正方形 SVG，`viewBox="0 0 1024 1024"`，放在源文件夹根目录，叫 `cover.svg`。
- 画面里有曲名。字体写系统字体并给出后备（`Helvetica Neue, Helvetica, Arial, sans-serif`；中文 `PingFang SC, Hiragino Sans GB, sans-serif`）。
- 不引用外部文件，不嵌入位图。
- 配色与 `visuals.palette` 和视频一致。
- 不使用真实人物的形象、商标或别人的作品。

## 7. 视频

视频是曲子的舞台画面，以抽象的视觉为主。

### 7.1 技术规格

| 项目 | 要求 |
|------|------|
| 比例 | 16:9（默认，1280×720）或 4:3。其它比例校验不通过 |
| 容器与编码 | MP4，H.264，`yuv420p`，60 fps，`+faststart` |
| 关键帧 | 至少每 2 秒一个（`-g 60`），播放器对齐时要跳转 |
| 音轨 | 不带音轨（`-an`）。声音只来自实时合成 |
| 长度 | `sync: "song"` 时等于曲子在写定速度下的长度 |
| 体积 | 没有限制，按画质需要定。成品可以只存在本地；要提交到 GitHub 的 `.agbsong` 必须小于 100 MB（GitHub 的单文件上限），更大的不提交，在 `.gitignore` 里写上 |
| 资产声明 | `assets.video` 写 `sha256` 和 `license`（含 `source`，说明画面是怎么来的） |

### 7.2 同步方式

- `sync: "song"`：画面跟随曲子的小节位置。按音乐分镜的视频用这个。现场变速时播放器按小节对齐并同比例改变视频速度，所以**画面必须按写定的 `time.bpm` 制作，曲子不能有 `tempoMap`**。
- `sync: "loop"`：循环播放，与位置无关。只用于氛围画面。

现场用的曲子必须用 `sync: "song"`。

### 7.3 画面怎么做

- **画面是时间的纯函数**：`make_video.py` 读 `song.json` 里的真实音符和 `form.json` 的曲式，每一帧只由时间算出来，不保存状态。鼓点、铜管、旋律在画面上的反应来自音符本身，不是按感觉摆的。改了音乐，重新渲染就自动对上。
- **每个段落有自己的场景**，段落切换时画面必须有看得出的变化。不能全曲一个画面。
- 脚本要能只渲染一帧（`--still <秒> out.png`）和一小段（`--clip <起> <止> out.mp4`），做的时候逐段检查，不要每次都渲染全曲。
- 不使用真实人物的形象、商标或别人的作品。

视频不一定用 `make_video.py` 写。也可以是一个独立的项目，放在 `songs/<slug>/video/`，例如用 Remotion 和 three.js（参照实现：[`songs/simulated-heart/video/`](songs/simulated-heart/video/)）。要求不变：每一帧是时间和真实音符的函数，能单独渲染一帧，目录里有 `README.md` 写明从头做一遍的命令；生成出来的中间文件和依赖不进 git。

### 7.3.1 帧率和流畅度

- 视频用 60 帧/秒。快速运动的粒子在 30 帧下全屏看会一顿一顿。
- 剪进来的片段帧率和成片不一样时（生成的片段多为 24 帧），不能靠重复帧凑数：先补帧到成片帧率，拉长播放的片段在两帧之间做混合。任何一帧都不应连续出现两次。

### 7.4 画面里不放文字

视觉以抽象为主。画面里**不放文字**：不写段落名、小节号、和弦、倒数，也不写曲名和调号。这些是做曲子时的分镜和乐理信息，观众不需要看；小节、拍、调和速度由播放器界面显示，并且会跟着移调和变速更新。

**唯一的例外是歌词。** 有歌声轨（§4.4.3）的曲子可以把正在唱的歌词打在画面上，参照 [`songs/simulated-heart/video/`](songs/simulated-heart/video/)：

- 歌词和每个词的时间从曲子的音符里取（`make_song.py` 把歌词按行写进 `form.json`），不另外手写一份；改了词或改了旋律，重新渲染就对上。
- 一次显示一行，放在画面下方，正在唱的词点亮；字要在亮的画面上也看得清（描边或压暗底部）。
- 只放唱出来的词，不放段落名、说明或翻译。

需要给台上的人提示时，用不带字的图形（例如随拍闪动的灯、随段落推进的进度线），并且做得不抢画面。

早先的两首（`neon-strut`、`slow-spin`）画面里带文字提示条，是这条规则之前做的，不要照着做。

### 7.5 生成的图片和视频片段

可以把图像模型生成的图片和视频片段剪进视频。参照实现：[`songs/chrome-engine/`](songs/chrome-engine/)（用 Grok 生成）。

- 素材放在 `songs/<slug>/media/`，**必须提交**：生成结果不可复现，丢了就做不出同一个视频。提示词写在 `media_prompts.json` 里一起提交。
- 提示词里不写真实人物、品牌、商标、现有作品的名字，要求画面里没有文字和标志；生成之后逐张检查。
- 脚本只负责播放、缩放、调亮度和剪辑，切点落在小节线上。片段比段落短时来回播放，不要跳帧。
- 片段缺失时脚本必须能退回到对应的静态图片，保证视频随时能重新渲染。
- `assets.video.license.source` 里写明哪些是程序生成、哪些是模型生成、用的是什么模型。生成内容的使用条款以模型提供方为准，发布前由曲目的所有者确认。

## 8. 交付标准

以下每一条都必须满足。

**格式**

```bash
agb song validate songs/<slug>.agbsong
```

- `valid: true`，`errors` 为空，`warnings` 为空。
- `player.playable: true`，`player.skipped` 为空（或已逐条说明）。

**声音**

```bash
agb song render songs/<slug>/<slug>.src --out-dir /tmp/<slug> --stems
```

看 `/tmp/<slug>/metrics.json`：

- `voicesStolen` 为 0，`maxConcurrentVoices` 不超过 32。不为 0 时用 `--from-tick`/`--to-tick` 分段渲染找到是哪几小节，把那里的和弦减音或缩短时值。
- `mix.clipCount` 为 0，`mix.peakDbfs` 在 -3 到 -0.5 之间。
- 每一轨的 `allSilent`、`nearSilent` 都是 false。
- 再用 `--transpose` 和 `--bpm` 分别取 `performance` 范围的两端各渲染一次，上面几条仍然成立。

**画面**

- 视频长度与曲子长度相差不超过 0.1 秒。
- 每个段落至少看过一帧静帧，另外看过全曲的缩略拼图，确认画面里除了歌词没有别的文字、每个段落的画面不同。

**在 app 里**

- 打开 `.agbsong`：装载动画之后默认进入视频，画面与声音从第一小节对齐。
- 移调、变速各试一次。
- 现场用的曲子：全屏模式下和 AI 乐手对话一次，确认它能在开放段即兴。

没有亲自验证的项目，在交付说明里明确写出“未验证”，不要写成已完成。

## 9. 提交

- 提交：`make_song.py`、`make_video.py`、`form.json`、`<slug>.src/song.json`、`<slug>.src/cover.svg`、`songs/<slug>.agbsong`；有采样时加 `make_samples.py` 和 `<slug>.src/samples/*.wav`；有生成素材时加 `media/` 和 `media_prompts.json`。
- 不提交：`<slug>.src/visuals/*.mp4`（由脚本重新生成，成品已经在 `.agbsong` 里）、渲染出来的 WAV。
- 成品 `songs/<slug>.agbsong` 不一定要提交：大文件（带高画质视频的）只存本地即可，把它写进 `.gitignore`；源文件（脚本、`song.json`、封面、采样、生成素材）照常提交，别人可以重新渲染、打包出同一个文件。
- `songs/<slug>.agbsong` 里的 `song.json` 必须与源文件夹里的完全相同。`cargo test -p agb-cli --test song` 会检查这一点，并检查每个提交的曲目都满足 §8 的格式标准。
- 提交信息写明曲名、风格、调和速度。
