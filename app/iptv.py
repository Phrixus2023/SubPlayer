"""电视 / 广播的预置频道。

只收「点开就能放」的公开 HLS 直链，不涉及账号和解析。
2026-12 这一版是按本机实测吞吐重新挑过的：清单里每一条都跑过单分片测速，
最慢的也在 600KB/s 以上（720p 够用），快的能到 20MB/s 以上。
公开源会失效，改这里即可增删；播放器每次进入「电视 / 广播」都会重新取一遍。

央视那几条网红源（voc 的 CCTV-1、iptv-org 里的 CCTV 全家桶）实测只有 10KB/s
到全部连不通；能正常看的是第二组：一台公网可达的 IPTV 转推盒子，序号 n 就是
CCTV-n，逐台抓帧核对过台标，单分片 8.8MB、实测 0.7–6MB/s。
"""

# (分组, 名称, 地址)
_TV = [
    # 央视：这组来自一台公网可达的 IPTV 转推盒子（118.122.144.115:8888）。
    # 序号 n 就是 CCTV-n，逐台抓帧核对过台标（1 综合 … 17 农业农村）。
    # 单分片约 8.8MB，实测 0.7–6MB/s，是这一版唯一能正常看央视的线路。
    ("央视", "央视一套 CCTV-1", "http://118.122.144.115:8888/newlive/live/hls/1/live.m3u8"),
    ("央视", "央视二套 财经", "http://118.122.144.115:8888/newlive/live/hls/2/live.m3u8"),
    ("央视", "央视三套 综艺", "http://118.122.144.115:8888/newlive/live/hls/3/live.m3u8"),
    ("央视", "央视四套 中文国际", "http://118.122.144.115:8888/newlive/live/hls/4/live.m3u8"),
    ("央视", "央视五套 体育", "http://118.122.144.115:8888/newlive/live/hls/5/live.m3u8"),
    ("央视", "央视六套 电影", "http://118.122.144.115:8888/newlive/live/hls/6/live.m3u8"),
    ("央视", "央视七套 国防军事", "http://118.122.144.115:8888/newlive/live/hls/7/live.m3u8"),
    ("央视", "央视八套 电视剧", "http://118.122.144.115:8888/newlive/live/hls/8/live.m3u8"),
    ("央视", "央视九套 纪录", "http://118.122.144.115:8888/newlive/live/hls/9/live.m3u8"),
    ("央视", "央视十套 科教", "http://118.122.144.115:8888/newlive/live/hls/10/live.m3u8"),
    ("央视", "央视十一套 戏曲", "http://118.122.144.115:8888/newlive/live/hls/11/live.m3u8"),
    ("央视", "央视十二套 社会与法", "http://118.122.144.115:8888/newlive/live/hls/12/live.m3u8"),
    ("央视", "央视十三套 新闻", "http://118.122.144.115:8888/newlive/live/hls/13/live.m3u8"),
    ("央视", "央视十四套 少儿", "http://118.122.144.115:8888/newlive/live/hls/14/live.m3u8"),
    ("央视", "央视十五套 音乐", "http://118.122.144.115:8888/newlive/live/hls/15/live.m3u8"),
    ("央视", "央视五套+ 体育赛事", "http://118.122.144.115:8888/newlive/live/hls/16/live.m3u8"),
    ("央视", "央视十七套 农业农村", "http://118.122.144.115:8888/newlive/live/hls/17/live.m3u8"),
    # 卫视
    ("卫视", "浙江卫视", "https://ali-m-l.cztv.com/channels/lantian/channel001/1080p.m3u8"),
    ("卫视", "浙江国际", "https://ali-m-l.cztv.com/channels/lantian/channel010/1080p.m3u8"),
    (
        "卫视",
        "湖南卫视",
        "http://hlsal-ldvt.qing.mgtv.com/nn_live/nn_x64/dWlwPTEyNy4wLjAuMSZ1aWQ9cWluZy1jbXMmbm5fdGltZXpvbmU9OCZjZG5leF9pZD1hbF9obHNfbGR2dCZ1dWlkPTliODY4NmU5ZTM2YzYwMmMmZT02OTE0NjA0JnY9MSZpZD1ITldTWkdTVCZzPTcwN2RiYTc2YzJjNmJmMTQ4MmUyZGYzOWU2NWM3YWFi/HNWSZGST.m3u8",
    ),
    ("卫视", "河北卫视", "https://event.pull.hebtv.com/live/live101.m3u8"),
    (
        "卫视",
        "新疆卫视",
        "https://infolive.hongshannet.cn/RedHillEye/1781077833267957853648adb1cc9957853648adb1cc9.m3u8?auth_key=1812613833-0-0-4dabcc60fbe41e40712b37dbf24dc877",
    ),
    ("卫视", "新疆卫视（三套）", "https://st-video.xjmty.com/fs/livedit/e55abfa37af26e19/8ce9971c2177b3dd.m3u8"),
    ("卫视", "西藏卫视（中文）", "https://pili-live-hls-zdzz-tv.zzxwcm.cn/zdzz-tv/nqzh.m3u8"),
    ("卫视", "内蒙古卫视", "http://play1-qk.nmtv.cn/live/1769652018126032.m3u8"),
    ("卫视", "内蒙古蒙语文化", "http://play1-qk.nmtv.cn/live/1769652109096027.m3u8"),
    ("卫视", "四川卫视", "http://118.122.144.115:8888/newlive/live/hls/18/live.m3u8"),
    # 浙江地方台（同一个 CDN，实测最稳的一批）
    ("浙江", "浙江新闻", "https://ali-m-l.cztv.com/channels/lantian/channel007/1080p.m3u8"),
    ("浙江", "浙江钱江", "https://ali-m-l.cztv.com/channels/lantian/channel002/1080p.m3u8"),
    ("浙江", "浙江教科", "https://ali-m-l.cztv.com/channels/lantian/channel004/1080p.m3u8"),
    ("浙江", "浙江民生", "https://ali-m-l.cztv.com/channels/lantian/channel006/1080p.m3u8"),
    ("浙江", "浙江经济", "https://ali-m-l.cztv.com/channels/lantian/channel003/1080p.m3u8"),
    ("浙江", "之江纪录", "https://ali-m-l.cztv.com/channels/lantian/channel012/1080p.m3u8"),
    # 城市台
    ("城市", "青岛新闻综合", "http://video10.qtv.com.cn/drm/qtv1at/manifest.m3u8"),
    ("城市", "青岛 QTV-2", "http://video10.qtv.com.cn/drm/qtv2at/manifest.m3u8"),
    ("城市", "青岛 QTV-3", "http://video10.qtv.com.cn/drm/qtv3at/manifest.m3u8"),
    ("城市", "东莞新闻综合", "https://stream.sun0769.com/dgrtv1/mp4tv1_800/index.m3u8"),
    ("城市", "兰州新闻综合", "https://liveplus.lzr.com.cn/xwzh/HD/live.m3u8"),
    ("城市", "兰州文旅", "https://liveplus.lzr.com.cn/wlpd/HD/live.m3u8"),
    ("城市", "宜昌三峡综合", "https://liveplay.ycrmt.cn/sxgd/zhpd.m3u8"),
    ("城市", "宜昌三峡旅游生活", "https://liveplay.ycrmt.cn/sxgd/lysh.m3u8"),
    ("城市", "福州新闻综合", "http://live.zohi.tv/video/s10001-fztv-1/index.m3u8"),
    ("城市", "延边汉语综合", "https://srs.iybtv.cn/video/YBTV11/index.m3u8"),
    ("城市", "赤峰综合", "http://play1-qk.nmtv.cn/live/1735546697341033.m3u8"),
    ("城市", "四平", "http://stream2.jlntv.cn/sptv/sd/live.m3u8?_upt=f27750421743154598"),
    ("城市", "兴隆综合", "https://jwcdnqx.hebyun.com.cn/live/xlzh/1500k/tzwj_video.m3u8"),
    ("城市", "康巴卫视", "http://110.185.237.164:8888/hls/30/index.m3u8"),
    ("城市", "江宁新闻综合", "https://jiangning-tv-playing-t.cm.jstv.com/jiangning-tv/jnxwzh.m3u8"),
    ("城市", "新昌新闻综合", "https://l.cztvcloud.com/channels/lantian/SXxinchang1/720p.m3u8"),
    ("城市", "余姚新闻综合", "https://l.cztvcloud.com/channels/lantian/SXyuyao1/720p.m3u8"),
    ("城市", "萧山新闻综合", "https://l.cztvcloud.com/channels/lantian/SXxiaoshan1/720p.m3u8"),
    ("城市", "上虞新闻综合", "https://l.cztvcloud.com/channels/lantian/SXshangyu1/720p.m3u8"),
]

_RADIO = [
    ("央广", "中国之声", "http://ngcdn001.cnr.cn/live/zgzs/index.m3u8"),
    ("央广", "经济之声", "http://ngcdn001.cnr.cn/live/jjzs/index.m3u8"),
    ("央广", "音乐之声", "http://ngcdn001.cnr.cn/live/yyzs/index.m3u8"),
    ("央广", "文艺之声", "http://ngcdn001.cnr.cn/live/wygb/index.m3u8"),
    ("央广", "都市之声", "http://ngcdn001.cnr.cn/live/dszs/index.m3u8"),
    ("央广", "民族之声", "http://ngcdn001.cnr.cn/live/mzzs/index.m3u8"),
]

PRESETS = {"tv": _TV, "radio": _RADIO}


def items(kind: str) -> list[dict]:
    rows = PRESETS.get((kind or "tv").strip().lower(), [])
    return [{"group": g, "name": n, "url": u} for g, n, u in rows]


def m3u(kind: str) -> str:
    """`#EXTINF:-1 group="…",名称` + 地址；播放器只认这两行，够用。"""
    out = ["#EXTM3U"]
    for row in items(kind):
        out.append(f'#EXTINF:-1 group="{row["group"]}",{row["name"]}')
        out.append(row["url"])
    return "\n".join(out) + "\n"
