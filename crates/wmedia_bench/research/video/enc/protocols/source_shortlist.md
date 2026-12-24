# Public video shortlist · 公开素材候选

[Research CSV](source_shortlist.csv) · [Active recipe](../../../../datasets/wmedia-bench.csv) · [Preparation](../../../../datasets/README.md) · [中文操作说明](../../../../datasets/README.zh.md)

This survey proposed 63 recordings across 60 content groups for development. Counts use the underlying game, film, presenter or program. Keep the four HandyGames broadcasts together even though they show different games.

The first intake used ten of the thirteen priority sources. The [locked recipe](../../../../datasets/wmedia-bench.lock.csv) records the reviewed windows and measured features. The research CSV preserves the original proposals.

首批 13 组中已收录 10 组。音霊魂子、Rust EC2 和 Throw Throw Burrito 在制备时遇到下载限流，仍为候选。下表的帧数和空间估算对应最初提案。后续收录的 YouTube 片段另见[正式清单](../../../../datasets/wmedia-bench.csv)。

| Category · 类别 | Files · 文件 | Distinct works · 独立内容 | First pass · 首批 |
|---|---:|---:|---:|
| Games · 游戏 | 26 | 26 | 5 |
| Animation · 二维动画 | 15 | 15 | 3 |
| CGI · 三维渲染 | 7 | 7 | 0 |
| Broadcasts · 直播合成 | 10 | 7 | 3 |
| Virtual presenters · 虚拟主播 | 5 | 5 | 2 |
| Total · 合计 | 63 | 60 | 13 |

素材来自 [Wikimedia Commons](https://commons.wikimedia.org/wiki/Category:Videos_of_video_game_gameplay) 的 55 份 WebM、[Xiph Twitch](https://media.xiph.org/video/derf/twitch/y4m/) 的 5 份游戏录像和 [AOM CTC](https://media.xiph.org/video/aomctc/test_set/b1_syn/) 的 3 份短片。40 份标称 30 或 60 fps。首批在 CSV 中标为 `review=first`，后续分类表只列其余候选。

原提案首批约需下载 4.87 GB，按建议帧数制备另需 22.93 GB。全部候选约需 75.45 GB 下载和 110.29 GB 裸流空间，其中 Xiph 的五份长游戏录像就占约 56 GB。优先选小文件，保留原生帧率。

## Evidence and limits · 核验范围

- Read HTTP range responses and container headers for all 63 files. Matched the 55 WebM files to Commons page metadata and checked public thumbnails. The eight Y4M sources use header dimensions, rates and byte counts. All identified as 8-bit 4:2:0. A thumbnail is a sample of the work, not a verified cut.
- 按片源原始规格记录。WebM 只检查文件头及公开预览，未逐帧核查整段，未生成哈希或编码分数。表中“观察重点”是选片提示。真实时间戳、逐行扫描、有效运动、切镜和压缩瑕疵仍需制备时检查。CHUNITHM 是实拍机台。角色访谈和 MV 请与真实直播区分。
- The [Xiph Twitch notice](https://media.xiph.org/video/derf/twitch/copyright.txt) distinguishes the recordings from underlying game rights. The [StarCraft note](https://media.xiph.org/video/aomctc/test_set/b1_syn/STARCRAFT_1080p60_Copyright.txt) mentions EuroTruck but links to STARCRAFT. The first 3,110,400 pixel bytes match frame 1781 (zero-based) of the long STARCRAFT source. The Cosmos filename says 25 fps but its Y4M header says 24. Use 24.
- 授权字段来自文件页或归档说明。下载、使用和再分发前核对原始许可及署名要求。WebM 转码不能作为无损基准。点击来源可查看文件页或归档说明，CSV 的 file_url 指向完整原文件。
- For admission, copy selected recipe fields from clip_id through pixel_format into the active manifest after reviewing the cut. Start times are proposals near the midpoint, using up to 600 frames. Short AOM excerpts start at frame zero and use 120 frames. Recheck the actual segment before running process. Do not pass the research CSV directly to the benchmark.
- Live 和 Recording 以整数或分数传入原生帧率，不补帧。优先检查已有平台转码的片段是否有重复帧。同一个频道的相近模板、同一作品的不同选段不要跨集合。

## First 13 · 首批 13 组

| Source | Content ID | Size @ fps | MB | 观察重点 |
|---|---|---|---:|---|
| [いるはーと · milk crown](https://commons.wikimedia.org/?curid=146742410) | `ileheart-milk-crown` | 1920×1080 @ 30 | 19.2 | 浅色渐变、线稿和低对比边缘 |
| [Kindred Zia · No Matter How Hard It Is](https://commons.wikimedia.org/?curid=142146430) | `kindred-zia` | 1920×1080 @ 60 | 99.7 | 花丛细节、角色与字幕 |
| [Not Broken](https://commons.wikimedia.org/?curid=181647730) | `not-broken` | 1620×1080 @ 30 | 10.5 | 手绘背景和局部动作 |
| [音霊魂子 · 雑談](https://commons.wikimedia.org/?curid=121818497) | `aogiri-tamako` | 1920×1080 @ 30 | 898.0 | 聊天框、静态背景与角色头发 |
| [RWBY VT · Ruby](https://commons.wikimedia.org/?curid=146776840) | `rwby-ruby` | 1920×1080 @ 60 | 44.0 | 虚拟角色轮廓和侧栏，预录短片 |
| [WE ARE FOOTBALL 2024](https://commons.wikimedia.org/?curid=147544841) | `handygames-live` | 1920×1080 @ 60 | 611.9 | 管理界面、密集小字与双人抠像 |
| [Jon Gjengset · Rust EC2](https://commons.wikimedia.org/?curid=153342307) | `rust-ec2` | 1920×1080 @ 30 | 1696.6 | 暗色代码、细线字形与右上角摄像头 |
| [Throw Throw Burrito!](https://commons.wikimedia.org/?curid=177676472) | `throw-throw-burrito` | 1920×1080 @ 30 | 893.1 | 主机位、小窗、姓名条与固定边框 |
| [Freedoom](https://commons.wikimedia.org/?curid=127473910) | `freedoom` | 1920×1080 @ 60 | 98.4 | 第一人称转向与像素纹理 |
| [Manifold Garden](https://commons.wikimedia.org/?curid=96291186) | `manifold-garden` | 1920×1080 @ 60 | 274.7 | 硬边、重复几何与视角变化 |
| [Mini Metro](https://commons.wikimedia.org/?curid=53665266) | `mini-metro` | 1280×716 @ 60 | 10.1 | 纯色图层、细线与局部移动 |
| [PAC-MAN 256](https://commons.wikimedia.org/?curid=48476237) | `pac-man-256` | 1920×1080 @ 60 | 116.8 | 高对比迷宫与连续滚动 |
| [0 A.D.](https://commons.wikimedia.org/?curid=79004910) | `zero-ad` | 1920×1080 @ 60 | 101.2 | 建筑、地表、单位与常驻小地图 |

## Games · 游戏

| Source | Content ID | Size @ fps | MB | 观察重点 |
|---|---|---|---:|---|
| [CHUNITHM · Ai Nov](https://commons.wikimedia.org/?curid=201853723) | `chunithm` | 1920×1080 @ 60 | 183.1 | 实拍街机屏幕和双手，单列统计 |
| [CS:GO](https://media.xiph.org/video/derf/twitch/y4m/) | `counter-strike-go` | 1920×1080 @ 60 | 11203.7 | 快速视角变化 |
| [Dark Souls II](https://commons.wikimedia.org/?curid=48477243) | `dark-souls-ii` | 1280×720 @ 60 | 140.6 | 第三人称跟拍、地面纹理和血条 |
| [DeadCore](https://commons.wikimedia.org/?curid=48476841) | `deadcore` | 1920×1080 @ 30 | 37.0 | 快速前进和叠加教程字幕 |
| [Epitome](https://commons.wikimedia.org/?curid=181825754) | `epitome` | 1920×1080 @ 60 | 451.7 | 三维世界、背包与多层 UI |
| [Fallout 4](https://media.xiph.org/video/derf/twitch/y4m/) | `fallout-4` | 1920×1080 @ 60 | 11203.7 | 开放世界材质 |
| [Flinthook](https://commons.wikimedia.org/?curid=49602854) | `flinthook` | 1920×1080 @ 30 | 48.9 | 像素平台、横向移动与静态边框 |
| [GTA V](https://media.xiph.org/video/derf/twitch/y4m/) | `gta-v` | 1920×1080 @ 60 | 11203.7 | 城市场景和镜头平移 |
| [Guacamelee!](https://commons.wikimedia.org/?curid=33841930) | `guacamelee` | 1280×720 @ 60 | 19.3 | 横版动作与粒子特效 |
| [Hearthstone](https://media.xiph.org/video/derf/twitch/y4m/) | `hearthstone` | 1920×1080 @ 60 | 11203.7 | 卡牌文字与局部效果 |
| [Hedgewars](https://commons.wikimedia.org/?curid=89646155) | `hedgewars` | 1920×1080 @ 60 | 30.0 | 横版小角色、暗部与黑边 |
| [MOTORSLICE · Bottles](https://commons.wikimedia.org/?curid=191426618) | `motorslice` | 1920×1080 @ 60 | 7.4 | 角色近景和高饱和色块 |
| [MultiVersus · Pros vs Devs](https://commons.wikimedia.org/?curid=146775188) | `multiversus` | 1920×1080 @ 60 | 466.7 | 多角色、伤害数字与场地 |
| [Neighbours Back From Hell](https://commons.wikimedia.org/?curid=147345036) | `neighbours-back-from-hell` | 1920×1080 @ 30 | 10.6 | 游戏预告剪辑，留意转场字幕 |
| [Red Eclipse](https://commons.wikimedia.org/?curid=48853573) | `red-eclipse` | 1920×1200 @ 30 | 156.2 | 第一人称移动、聊天与计分栏 |
| [Rust](https://media.xiph.org/video/derf/twitch/y4m/) | `rust-game` | 1920×1080 @ 60 | 11203.7 | 户外纹理与运动 |
| [StarCraft](https://media.xiph.org/video/aomctc/test_set/b1_syn/STARCRAFT_1080p60_Copyright.txt) | `starcraft` | 1920×1080 @ 60 | 404.4 | 即时战略小单位与 HUD |
| [Starfield · Spaceflight](https://commons.wikimedia.org/?curid=193623037) | `starfield` | 1920×1080 @ 30000/1001 | 14.3 | 深色背景、细线仪表与飞行 |
| [Street Fighter V · TGS](https://commons.wikimedia.org/?curid=152975773) | `street-fighter-v` | 1920×1080 @ 30000/1001 | 731.0 | 格斗画面与字幕，选实际游戏段 |
| [Total War · Pharaoh](https://commons.wikimedia.org/?curid=147952393) | `total-war-pharaoh` | 1920×1080 @ 60 | 216.0 | 战场纹理与密集面板 |
| [Tux Racer](https://commons.wikimedia.org/?curid=80934771) | `tux-racer` | 1280×960 @ 60 | 32.4 | 雪地、树木与前进运动 |

## Animation · 二维动画

| Source | Content ID | Size @ fps | MB | 观察重点 |
|---|---|---|---:|---|
| [Afternoon Class](https://commons.wikimedia.org/?curid=197148187) | `afternoon-class` | 1920×1080 @ 24 | 47.4 | 角色表情和夸张动作 |
| [Hank Howell · Bun Hunting](https://commons.wikimedia.org/?curid=150557359) | `hank-howell` | 3840×2160 @ 24 | 121.3 | 高分辨率二维画面 |
| [Indigo](https://commons.wikimedia.org/?curid=149434562) | `indigo` | 1920×1080 @ 24 | 43.8 | 暗部色块与颗粒状亮点 |
| [Lost Flower](https://commons.wikimedia.org/?curid=118777687) | `lost-flower` | 1280×720 @ 24 | 17.0 | 低分辨率二维动画 |
| [Batería baja](https://commons.wikimedia.org/?curid=143759735) | `low-battery` | 1920×1080 @ 24 | 18.3 | 霓虹文字与角色边缘 |
| [Mira’s Journal](https://commons.wikimedia.org/?curid=144592772) | `miras-journal` | 1920×1080 @ 25 | 25.5 | 纸张纹理和铅笔细线 |
| [Obsolete](https://commons.wikimedia.org/?curid=143148567) | `obsolete` | 1920×1080 @ 24 | 142.5 | 斜向线条与平涂背景 |
| [(OO)](https://commons.wikimedia.org/?curid=197148047) | `oo-short` | 1920×1080 @ 24 | 30.9 | 黑底、高饱和光效与细线 |
| [Sheep Possible](https://commons.wikimedia.org/?curid=146789463) | `sheep-possible` | 1920×1080 @ 25 | 9.5 | 暗色渐变与高亮轮廓 |
| [sitelen soweli](https://commons.wikimedia.org/?curid=162920435) | `sitelen-soweli` | 1920×1080 @ 24 | 41.3 | 白底细笔画与留白 |
| [Telescope](https://commons.wikimedia.org/?curid=147007275) | `telescope` | 1280×720 @ 24 | 15.1 | 淡色背景和轮廓 |
| [Wendy the Witch](https://commons.wikimedia.org/?curid=146489492) | `wendy-the-witch` | 1920×1080 @ 24 | 24.9 | 二维角色与背景 |

## CGI · 三维渲染

| Source | Content ID | Size @ fps | MB | 观察重点 |
|---|---|---|---:|---|
| [Caminandes · Gran Dillama](https://commons.wikimedia.org/?curid=46670912) | `caminandes` | 1920×1080 @ 24 | 68.6 | 户外背景与动物角色 |
| [Coffee Run](https://commons.wikimedia.org/?curid=90795798) | `coffee-run` | 1920×804 @ 24 | 29.3 | 风格化运动与宽画幅 |
| [Cosmos Laundromat · Tree Trunk](https://media.xiph.org/video/aomctc/test_set/b1_syn/CosmosTreeTrunk_sdr_2048x858_25_8bit_Copyright.txt) | `cosmos-laundromat` | 2048×858 @ 24 | 342.7 | 树干纹理与超宽画幅 |
| [Glass Half](https://media.xiph.org/video/aomctc/test_set/b1_syn/GlassHalf_1920x1080p_24p_8bit_420_Copyright.txt) | `glass-half` | 1920×1080 @ 24 | 404.4 | 卡通渲染、轮廓和阴影 |
| [Spring](https://commons.wikimedia.org/?curid=77900952) | `spring` | 2048×858 @ 24 | 81.8 | 植被、光照与自然材质 |
| [Sprite Fright](https://commons.wikimedia.org/?curid=112031806) | `sprite-fright` | 2048×858 @ 24 | 158.6 | 多角色与森林背景 |
| [WING IT!](https://commons.wikimedia.org/?curid=137469478) | `wing-it` | 1920×1080 @ 24 | 36.2 | 快速角色动作和形变 |

## Broadcasts · 直播合成

| Source | Content ID | Size @ fps | MB | 观察重点 |
|---|---|---|---:|---|
| [Camp Camp · Leap Day](https://commons.wikimedia.org/?curid=146777193) | `camp-camp` | 1920×1080 @ 30 | 2170.1 | 棚内多人、倒计时与人物卡 |
| [Fantastic Contraption](https://commons.wikimedia.org/?curid=48175555) | `fantastic-contraption` | 1280×720 @ 30 | 1194.7 | VR 游戏与混合现实切换，需选到真人段 |
| [DE-EXIT](https://commons.wikimedia.org/?curid=150896997) | `handygames-live` | 1920×1080 @ 30 | 1918.5 | 高饱和度场景、双人摄像头与台标 |
| [Endling](https://commons.wikimedia.org/?curid=150952097) | `handygames-live` | 1920×1080 @ 30 | 1588.4 | 暗色横版场景与单人摄像头 |
| [Oddsparks](https://commons.wikimedia.org/?curid=150869308) | `handygames-live` | 1920×1080 @ 60 | 904.7 | 工厂场景、物品栏与双人抠像 |
| [NASA · Hunt Galaxies](https://commons.wikimedia.org/?curid=187903209) | `nasa-galaxies` | 1920×1080 @ 30000/1001 | 687.5 | 网页演示、两路人像与小字 |
| [Twitch & Co.](https://commons.wikimedia.org/?curid=147851994) | `twitch-education` | 1920×1080 @ 30 | 621.4 | 圆形双人视窗与静态底板 |

## Virtual presenters · 虚拟主播

| Source | Content ID | Size @ fps | MB | 观察重点 |
|---|---|---|---:|---|
| [戌神ころね · Sonic Rings](https://commons.wikimedia.org/?curid=190468837) | `inugami-korone` | 1920×1080 @ 24000/1001 | 70.7 | 访谈短片，角色与像素游戏背景 |
| [Kizuna AI · SCP](https://commons.wikimedia.org/?curid=95291262) | `kizuna-ai` | 1920×1080 @ 30 | 30.2 | 角色讲解与插画、文字切换，需选到角色出镜段 |
| [lack · Live2D](https://commons.wikimedia.org/?curid=117793792) | `lack-live2d` | 1920×1080 @ 30 | 761.8 | 数绘软件、笔触与右侧虚拟形象 |
