#!/usr/bin/env python3
"""从本机完整库规则生成 data/i18n 的内容译表（P3 数据生产）。

开发期工具，不引入运行时依赖；需要 Python 包：pypinyin、jieba、opencc。
人工覆盖表写在本文件顶部，重新生成时保留原有手动条目（source=manual）。

生成：
  data/i18n/places.tsv      5013 条（en / ja / aliases / source）
  data/i18n/lines.tsv       806 条
  data/i18n/companies.tsv   50 条
  data/i18n/formations.tsv  含中文编组备注（425 条）
车种表（14 条）极小，仍人工维护，脚本不覆盖。

用法：
  py scripts/data/i18n_gen_data.py --db out/timetable/llt-timetable.sqlite
"""

from __future__ import annotations

import argparse
import re
import sqlite3
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
OUT_DIR = REPO_ROOT / "data" / "i18n"

# ---------------------------------------------------------------------------
# 人工覆盖表
# ---------------------------------------------------------------------------

# 英文大站 / 港澳台 / 少数民族 / 常用特例（其余由拼音规则生成）。
PLACE_EN_OVERRIDES: dict[str, str] = {
    "北京": "Beijing", "北京南": "Beijing South", "北京西": "Beijing West",
    "北京北": "Beijing North", "北京东": "Beijing East", "北京朝阳": "Beijing Chaoyang",
    "北京丰台": "Beijing Fengtai", "北京大兴": "Beijing Daxing", "北京通州": "Beijing Tongzhou",
    "上海": "Shanghai", "上海虹桥": "Shanghai Hongqiao", "上海南": "Shanghai South",
    "上海西": "Shanghai West", "上海松江": "Shanghai Songjiang", "上海浦东": "Shanghai Pudong",
    "天津": "Tianjin", "天津西": "Tianjin West", "天津南": "Tianjin South", "天津北": "Tianjin North",
    "天津东": "Tianjin East", "滨海": "Binhai", "滨海西": "Binhai West", "滨海北": "Binhai North",
    "塘沽": "Tanggu", "军粮城北": "Junliangcheng North", "武清": "Wuqing", "宝坻": "Baodi",
    "蓟州": "Jizhou", "蓟州北": "Jizhou North",
    "重庆": "Chongqing", "重庆北": "Chongqing North", "重庆西": "Chongqing West",
    "重庆东": "Chongqing East", "重庆南": "Chongqing South", "万州北": "Wanzhou North",
    "涪陵": "Fuling", "涪陵北": "Fuling North", "黔江": "Qianjiang",
    "广州": "Guangzhou", "广州南": "Guangzhou South", "广州东": "Guangzhou East",
    "广州北": "Guangzhou North", "广州白云": "Guangzhou Baiyun", "广州塔": "Canton Tower",
    "广州莲花山": "Guangzhou Lianhuashan", "广州长隆": "Guangzhou Chimelong",
    "广州大学城": "Guangzhou University Town", "广州新塘": "Guangzhou Xintang",
    "深圳": "Shenzhen", "深圳北": "Shenzhen North", "深圳东": "Shenzhen East",
    "深圳西": "Shenzhen West", "福田": "Futian", "深圳坪山": "Shenzhen Pingshan",
    "香港": "Hong Kong", "香港西九龙": "Hong Kong West Kowloon", "香港红磡": "Hung Hom",
    "红磡": "Hung Hom", "九龙": "Kowloon", "香港边界": "Hong Kong Boundary",
    "澳门": "Macau", "台北": "Taipei", "高雄": "Kaohsiung", "台中": "Taichung",
    "台南": "Tainan", "花莲": "Hualien", "台东": "Taitung", "新北": "New Taipei",
    "桃园": "Taoyuan", "新竹": "Hsinchu", "嘉义": "Chiayi",
    "石家庄": "Shijiazhuang", "石家庄北": "Shijiazhuang North", "正定机场": "Zhengding Airport",
    "太原": "Taiyuan", "太原南": "Taiyuan South", "大同": "Datong", "大同南": "Datong South",
    "运城": "Yuncheng", "运城北": "Yuncheng North", "长治": "Changzhi", "长治东": "Changzhi East",
    "长治北": "Changzhi North", "晋城": "Jincheng", "晋城东": "Jincheng East",
    "呼和浩特": "Hohhot", "呼和浩特东": "Hohhot East", "包头": "Baotou", "包头东": "Baotou East",
    "鄂尔多斯": "Ordos", "赤峰": "Chifeng", "通辽": "Tongliao", "呼伦贝尔": "Hulunbuir",
    "乌兰察布": "Ulanqab", "锡林浩特": "Xilinhot", "二连浩特": "Erenhot", "满洲里": "Manzhouli",
    "牙克石": "Yakeshi", "加格达奇": "Jiagedaqi", "漠河": "Mohe", "根河": "Genhe",
    "扎兰屯": "Zalantun", "乌海": "Wuhai", "乌海西": "Wuhai West", "巴彦淖尔": "Bayannur",
    "临河": "Linhe", "乌审旗": "Uxin Banner", "乌拉特前旗": "Urad Front Banner",
    "杭锦旗": "Hanggin Banner", "杭锦后旗": "Hanggin Rear Banner", "正镶白旗": "Zhengxiangbai Banner",
    "阿巴嘎旗": "Abag Banner", "白旗": "Bai Banner", "红旗": "Hongqi Banner",
    "沈阳": "Shenyang", "沈阳北": "Shenyang North", "沈阳南": "Shenyang South",
    "大连": "Dalian", "大连北": "Dalian North", "鞍山": "Anshan", "鞍山西": "Anshan West",
    "抚顺": "Fushun", "抚顺北": "Fushun North", "本溪": "Benxi", "丹东": "Dandong",
    "锦州": "Jinzhou", "锦州南": "Jinzhou South", "营口": "Yingkou", "营口东": "Yingkou East",
    "阜新": "Fuxin", "辽阳": "Liaoyang", "盘锦": "Panjin", "盘锦北": "Panjin North",
    "铁岭": "Tieling", "铁岭西": "Tieling West", "朝阳": "Chaoyang", "朝阳南": "Chaoyang South",
    "葫芦岛": "Huludao", "葫芦岛北": "Huludao North", "绥中": "Suizhong",
    "长春": "Changchun", "长春西": "Changchun West", "吉林": "Jilin", "四平": "Siping",
    "四平东": "Siping East", "辽源": "Liaoyuan", "通化": "Tonghua", "白山": "Baishan",
    "松原": "Songyuan", "白城": "Baicheng", "延吉": "Yanji", "延吉西": "Yanji West",
    "图们": "Tumen", "图们北": "Tumen North", "珲春": "Hunchun", "敦化": "Dunhua",
    "长白山": "Changbaishan",
    "哈尔滨": "Harbin", "哈尔滨西": "Harbin West", "哈尔滨北": "Harbin North",
    "哈尔滨东": "Harbin East", "齐齐哈尔": "Qiqihar", "齐齐哈尔南": "Qiqihar South",
    "牡丹江": "Mudanjiang", "佳木斯": "Jiamusi", "大庆": "Daqing", "大庆东": "Daqing East",
    "大庆西": "Daqing West", "伊春": "Yichun", "鸡西": "Jixi", "鹤岗": "Hegang",
    "双鸭山": "Shuangyashan", "七台河": "Qitaihe", "绥化": "Suihua", "黑河": "Heihe",
    "绥芬河": "Suifenhe", "北安": "Bei'an", "五大连池": "Wudalianchi", "海伦": "Hailun",
    "南京": "Nanjing", "南京南": "Nanjing South", "南京北": "Nanjing North",
    "苏州": "Suzhou", "苏州北": "Suzhou North", "苏州园区": "Suzhou Industrial Park",
    "苏州新区": "Suzhou New District", "无锡": "Wuxi", "无锡东": "Wuxi East",
    "无锡新区": "Wuxi New District", "常州": "Changzhou", "常州北": "Changzhou North",
    "镇江": "Zhenjiang", "镇江关": "Zhenjiang Pass", "扬州": "Yangzhou", "扬州东": "Yangzhou East",
    "泰州": "Taizhou", "南通": "Nantong", "南通西": "Nantong West", "盐城": "Yancheng",
    "淮安": "Huai'an", "淮安东": "Huai'an East", "宿迁": "Suqian", "徐州": "Xuzhou",
    "徐州东": "Xuzhou East", "连云港": "Lianyungang", "连云港东": "Lianyungang East",
    "连云港港": "Lianyungang Port", "淮北": "Huaibei", "宿州": "Suzhou",
    "杭州": "Hangzhou", "杭州东": "Hangzhou East", "杭州南": "Hangzhou South",
    "杭州西": "Hangzhou West", "宁波": "Ningbo", "温州": "Wenzhou", "温州南": "Wenzhou South",
    "嘉兴": "Jiaxing", "嘉兴南": "Jiaxing South", "湖州": "Huzhou", "绍兴": "Shaoxing",
    "绍兴北": "Shaoxing North", "金华": "Jinhua", "金华运": "Jinhua East", "衢州": "Quzhou",
    "舟山": "Zhoushan", "台州": "Taizhou", "台州西": "Taizhou West", "丽水": "Lishui",
    "义乌": "Yiwu", "余姚": "Yuyao", "慈溪": "Cixi", "诸暨": "Zhuji", "海宁": "Haining",
    "合肥": "Hefei", "合肥南": "Hefei South", "合肥西": "Hefei West", "芜湖": "Wuhu",
    "芜湖新": "Wuhu New", "芜湖大": "Wuhu East", "蚌埠": "Bengbu", "蚌埠南": "Bengbu South",
    "淮南": "Huainan", "淮南东": "Huainan East", "马鞍山": "Ma'anshan",
    "马鞍山南": "Ma'anshan South", "马鞍山东": "Ma'anshan East", "铜陵": "Tongling",
    "铜陵北": "Tongling North", "安庆": "Anqing", "安庆西": "Anqing West", "黄山": "Huangshan",
    "黄山北": "Huangshan North", "滁州": "Chuzhou", "滁州北": "Chuzhou North",
    "阜阳": "Fuyang", "阜阳西": "Fuyang West", "六安": "Lu'an", "亳州": "Bozhou",
    "亳州南": "Bozhou South", "池州": "Chizhou", "宣城": "Xuancheng", "宣城北": "Xuancheng North",
    "福州": "Fuzhou", "福州南": "Fuzhou South", "厦门": "Xiamen", "厦门北": "Xiamen North",
    "厦门高崎": "Xiamen Gaoqi", "泉州": "Quanzhou", "泉州南": "Quanzhou South",
    "漳州": "Zhangzhou", "莆田": "Putian", "三明": "Sanming", "三明北": "Sanming North",
    "南平": "Nanping", "南平北": "Nanping North", "南平市": "Nanpingshi",
    "龙岩": "Longyan", "宁德": "Ningde", "晋江": "Jinjiang", "福鼎": "Fuding",
    "南昌": "Nanchang", "南昌西": "Nanchang West", "南昌东": "Nanchang East",
    "九江": "Jiujiang", "九江东": "Jiujiang East", "景德镇": "Jingdezhen",
    "景德镇北": "Jingdezhen North", "萍乡": "Pingxiang", "萍乡北": "Pingxiang North",
    "新余": "Xinyu", "新余北": "Xinyu North", "鹰潭": "Yingtan", "鹰潭北": "Yingtan North",
    "赣州": "Ganzhou", "赣州西": "Ganzhou West", "吉安": "Ji'an", "吉安西": "Ji'an West",
    "宜春": "Yichun", "宜春西": "Yichun West", "抚州": "Fuzhou", "上饶": "Shangrao",
    "济南": "Jinan", "济南西": "Jinan West", "济南东": "Jinan East", "青岛": "Qingdao",
    "青岛北": "Qingdao North", "淄博": "Zibo", "枣庄": "Zaozhuang", "东营": "Dongying",
    "烟台": "Yantai", "潍坊": "Weifang", "潍坊北": "Weifang North", "济宁": "Jining",
    "济宁北": "Jining North", "泰安": "Tai'an", "威海": "Weihai", "威海北": "Weihai North",
    "日照": "Rizhao", "日照西": "Rizhao West", "临沂": "Linyi", "临沂北": "Linyi North",
    "德州": "Dezhou", "德州东": "Dezhou East", "聊城": "Liaocheng", "聊城西": "Liaocheng West",
    "滨州": "Binzhou", "菏泽": "Heze", "菏泽东": "Heze East", "曲阜东": "Qufu East",
    "泰安镇": "Tai'an Town", "威海桃威铁路有限公司": "Weihai Taowei Railway Co., Ltd.",
    "郑州": "Zhengzhou", "郑州东": "Zhengzhou East", "郑州西": "Zhengzhou West",
    "郑州航空港": "Zhengzhou Airport Economy Zone", "开封": "Kaifeng", "开封北": "Kaifeng North",
    "洛阳": "Luoyang", "洛阳龙门": "Luoyang Longmen", "平顶山": "Pingdingshan",
    "平顶山西": "Pingdingshan West", "安阳": "Anyang", "安阳东": "Anyang East",
    "鹤壁": "Hebi", "鹤壁东": "Hebi East", "新乡": "Xinxiang", "新乡东": "Xinxiang East",
    "焦作": "Jiaozuo", "濮阳": "Puyang", "许昌": "Xuchang", "许昌东": "Xuchang East",
    "漯河": "Luohe", "漯河西": "Luohe West", "三门峡": "Sanmenxia",
    "三门峡南": "Sanmenxia South", "南阳": "Nanyang", "南阳东": "Nanyang East",
    "商丘": "Shangqiu", "信阳": "Xinyang", "信阳东": "Xinyang East", "周口": "Zhoukou",
    "周口东": "Zhoukou East", "驻马店": "Zhumadian", "驻马店西": "Zhumadian West",
    "武汉": "Wuhan", "武汉东": "Wuhan East", "汉口": "Hankou", "武昌": "Wuchang",
    "黄石": "Huangshi", "黄石北": "Huangshi North", "十堰": "Shiyan", "十堰东": "Shiyan East",
    "宜昌": "Yichang", "宜昌东": "Yichang East", "襄阳": "Xiangyang", "襄阳东": "Xiangyang East",
    "鄂州": "Ezhou", "荆门": "Jingmen", "孝感": "Xiaogan", "孝感北": "Xiaogan North",
    "荆州": "Jingzhou", "黄冈": "Huanggang", "黄冈东": "Huanggang East",
    "咸宁": "Xianning", "咸宁北": "Xianning North", "随州": "Suizhou", "恩施": "Enshi",
    "长沙": "Changsha", "长沙南": "Changsha South", "长沙西": "Changsha West",
    "株洲": "Zhuzhou", "株洲西": "Zhuzhou West", "湘潭": "Xiangtan", "湘潭北": "Xiangtan North",
    "衡阳": "Hengyang", "衡阳东": "Hengyang East", "邵阳": "Shaoyang", "邵阳北": "Shaoyang North",
    "岳阳": "Yueyang", "岳阳东": "Yueyang East", "常德": "Changde", "张家界": "Zhangjiajie",
    "张家界西": "Zhangjiajie West", "益阳": "Yiyang", "郴州": "Chenzhou", "郴州西": "Chenzhou West",
    "永州": "Yongzhou", "怀化": "Huaihua", "怀化南": "Huaihua South", "娄底": "Loudi",
    "娄底南": "Loudi South", "湘西": "Xiangxi",
    "韶关": "Shaoguan", "韶关东": "Shaoguan East", "珠海": "Zhuhai", "珠海北": "Zhuhai North",
    "汕头": "Shantou", "佛山": "Foshan", "佛山西": "Foshan West", "江门": "Jiangmen",
    "湛江": "Zhanjiang", "湛江西": "Zhanjiang West", "茂名": "Maoming", "肇庆": "Zhaoqing",
    "肇庆东": "Zhaoqing East", "惠州": "Huizhou", "惠州北": "Huizhou North",
    "梅州": "Meizhou", "梅州西": "Meizhou West", "汕尾": "Shanwei", "河源": "Heyuan",
    "河源东": "Heyuan East", "阳江": "Yangjiang", "清远": "Qingyuan", "东莞": "Dongguan",
    "东莞西": "Dongguan West", "东莞港": "Dongguan Port", "中山": "Zhongshan",
    "中山北": "Zhongshan North", "潮州": "Chaozhou", "揭阳": "Jieyang", "云浮": "Yunfu",
    "博罗": "Boluo", "惠东": "Huidong",
    "南宁": "Nanning", "南宁东": "Nanning East", "柳州": "Liuzhou", "柳州北": "Liuzhou North",
    "桂林": "Guilin", "桂林北": "Guilin North", "桂林西": "Guilin West", "梧州": "Wuzhou",
    "北海": "Beihai", "防城港": "Fangchenggang", "防城港北": "Fangchenggang North",
    "钦州": "Qinzhou", "钦州东": "Qinzhou East", "贵港": "Guigang", "玉林": "Yulin",
    "百色": "Baise", "贺州": "Hezhou", "河池": "Hechi", "来宾": "Laibin",
    "来宾北": "Laibin North", "崇左": "Chongzuo", "凭祥": "Pingxiang",
    "海口": "Haikou", "海口东": "Haikou East", "三亚": "Sanya", "儋州": "Danzhou",
    "琼海": "Qionghai", "万宁": "Wanning", "文昌": "Wenchang", "陵水": "Lingshui",
    "东方": "Dongfang", "五指山": "Wuzhishan",
    "成都": "Chengdu", "成都东": "Chengdu East", "成都南": "Chengdu South",
    "成都西": "Chengdu West", "成都天府": "Chengdu Tianfu", "绵阳": "Mianyang",
    "德阳": "Deyang", "德阳南": "Deyang South", "绵竹": "Mianzhu", "广元": "Guangyuan",
    "绵阳北": "Mianyang North", "南充": "Nanchong", "南充北": "Nanchong North",
    "遂宁": "Suining", "达州": "Dazhou", "达州东": "Dazhou East", "内江": "Neijiang",
    "内江州": "Neijiang North", "自贡": "Zigong", "泸州": "Luzhou", "宜宾": "Yibin",
    "宜宾西": "Yibin West", "乐山": "Leshan", "乐山北": "Leshan North", "眉山": "Meishan",
    "眉山东": "Meishan East", "资阳": "Ziyang", "资阳北": "Ziyang North",
    "雅安": "Ya'an", "巴中": "Bazhong", "攀枝花": "Panzhihua", "攀枝花南": "Panzhihua South",
    "峨眉山": "Emeishan", "九寨沟": "Jiuzhaigou", "都江堰": "Dujiangyan", "阆中": "Langzhong",
    "广安": "Guang'an", "广安南": "Guang'an South", "邻水": "Linshui",
    "贵阳": "Guiyang", "贵阳北": "Guiyang North", "贵阳东": "Guiyang East",
    "遵义": "Zunyi", "遵义南": "Zunyi South", "六盘水": "Liupanshui",
    "六盘水东": "Liupanshui East", "安顺": "Anshun", "安顺西": "Anshun West",
    "凯里": "Kaili", "凯里南": "Kaili South", "铜仁": "Tongren", "铜仁南": "Tongren South",
    "毕节": "Bijie", "兴义": "Xingyi", "都匀": "Duyun", "都匀东": "Duyun East",
    "昆明": "Kunming", "昆明南": "Kunming South", "曲靖": "Qujing", "曲靖北": "Qujing North",
    "玉溪": "Yuxi", "保山": "Baoshan", "昭通": "Zhaotong", "昭通北": "Zhaotong North",
    "大理": "Dali", "丽江": "Lijiang", "临沧": "Lincang", "普洱": "Pu'er",
    "西双版纳": "Xishuangbanna", "香格里拉": "Shangri-La", "腾冲": "Tengchong",
    "瑞丽": "Ruili", "芒市": "Mangshi", "楚雄": "Chuxiong", "红河": "Honghe",
    "文山": "Wenshan", "景洪": "Jinghong", "建水": "Jianshui", "蒙自": "Mengzi",
    "弥勒": "Mile", "普者黑": "Puzhehei", "广南": "Guangnan",
    "西安": "Xi'an", "西安北": "Xi'an North", "西安西": "Xi'an West",
    "西安东": "Xi'an East", "延安": "Yan'an", "宝鸡": "Baoji", "宝鸡南": "Baoji South",
    "咸阳": "Xianyang", "咸阳北": "Xianyang North", "咸阳秦都": "Xianyang Qindu",
    "渭南": "Weinan", "渭南北": "Weinan North", "汉中": "Hanzhong", "安康": "Ankang",
    "安康东": "Ankang East", "商洛": "Shangluo", "商洛北": "Shangluo North",
    "铜川": "Tongchuan", "铜川东": "Tongchuan East", "榆林": "Yulin", "榆林南": "Yulin South",
    "绥德": "Suide", "华山": "Huashan", "华山北": "Huashan North", "临潼": "Lintong",
    "临潼东": "Lintong East",
    "兰州": "Lanzhou", "兰州西": "Lanzhou West", "兰州东": "Lanzhou East",
    "兰州新区": "Lanzhou New Area", "天水": "Tianshui", "天水南": "Tianshui South",
    "嘉峪关": "Jiayuguan", "嘉峪关南": "Jiayuguan South", "酒泉": "Jiuquan",
    "酒泉南": "Jiuquan South", "张掖": "Zhangye", "张掖西": "Zhangye West",
    "武威": "Wuwei", "武威东": "Wuwei East", "金昌": "Jinchang", "白银": "Baiyin",
    "白银西": "Baiyin West", "定西": "Dingxi", "定西北": "Dingxi North",
    "平凉": "Pingliang", "平凉南": "Pingliang South", "庆阳": "Qingyang",
    "陇南": "Longnan", "临夏": "Linxia", "甘南": "Gannan", "敦煌": "Dunhuang",
    "鸣沙山": "Mingshashan", "西宁": "Xining", "西宁西": "Xining West",
    "格尔木": "Golmud", "德令哈": "Delingha", "茶卡": "Chaka", "乌兰": "Ulan",
    "玉树": "Yushu", "同仁": "Tongren", "拉萨": "Lhasa", "日喀则": "Shigatse",
    "林芝": "Nyingchi", "山南": "Shannan", "那曲": "Nagqu", "昌都": "Qamdo",
    "阿里": "Ngari", "羊八井": "Yangbajing",
    "银川": "Yinchuan", "银川东": "Yinchuan East", "石嘴山": "Shizuishan",
    "石嘴山南": "Shizuishan South", "吴忠": "Wuzhong", "中卫": "Zhongwei",
    "中卫南": "Zhongwei South", "固原": "Guyuan",
    "乌鲁木齐": "Urumqi", "乌鲁木齐南": "Urumqi South", "乌鲁木齐东": "Urumqi East",
    "喀什": "Kashgar", "和田": "Hotan", "阿克苏": "Aksu", "库尔勒": "Korla",
    "吐鲁番": "Turpan", "吐鲁番北": "Turpan North", "哈密": "Hami", "伊宁": "Yining",
    "塔城": "Tacheng", "阿勒泰": "Altay", "克拉玛依": "Karamay", "石河子": "Shihezi",
    "奎屯": "Kuitun", "博乐": "Bole", "阿拉山口": "Alashankou", "霍尔果斯": "Khorgos",
    "鄯善": "Shanshan", "鄯善北": "Shanshan North", "若羌": "Ruoqiang",
    "库车": "Kuche", "莎车": "Shache", "叶城": "Yecheng", "精河": "Jinghe",
    "草河口": "Caohekou", "亚布力": "Yabuli", "亚布力西": "Yabuli West",
    "磨憨（境）": "Mohan (Border)", "磨憨": "Mohan", "河口北": "Hekou North",
    "丹东": "Dandong", "东兴市": "Dongxing", "凭祥": "Pingxiang", "绥芬河": "Suifenhe",
    "满洲里": "Manzhouli", "二连浩特": "Erenhot", "阿拉山口": "Alashankou",
    "霍尔果斯": "Khorgos", "塔什库尔干": "Taxkorgan", "红其拉甫": "Khunjerab",
    "歙县": "Shexian", "歙县北": "Shexian North", "黟县": "Yixian", "黟县东": "Yixian East",
    "祁门": "Qimen", "祁门南": "Qimen South", "绩溪": "Jixi", "绩溪北": "Jixi North",
    "旌德": "Jingde", "宣汉": "Xuanhan", "渠县": "Quxian", "大竹": "Dazhu",
    "铅山": "Yanshan", "铅山西": "Yanshan West", "弋阳": "Yiyang", "弋阳东": "Yiyang East",
    "鹰潭": "Yingtan", "贵溪": "Guixi", "横峰": "Hengfeng", "樟树": "Zhangshu",
    "樟树东": "Zhangshu East", "丰城": "Fengcheng", "丰城东": "Fengcheng East",
    "德兴": "Dexing", "婺源": "Wuyuan", "鄱阳": "Poyang", "余干": "Yugan",
    "乐平": "Leping", "乐平市": "Leping", "万年": "Wannian",
    "长汀": "Changting", "长汀南": "Changting South", "连城": "Liancheng",
    "上杭": "Shanghang", "古田": "Gutian", "古田会址": "Gutian Congress Site",
    "长寿": "Changshou", "长寿北": "Changshou North", "长寿湖": "Changshou Lake",
    "垫江": "Dianjiang", "梁平": "Liangping", "梁平南": "Liangping South",
    "万州": "Wanzhou", "万州北": "Wanzhou North", "云阳": "Yunyang", "奉节": "Fengjie",
    "巫山": "Wushan", "巫溪": "Wuxi", "开州": "Kaizhou", "城口": "Chengkou",
    "大足": "Dazu", "大足南": "Dazu South", "荣昌": "Rongchang", "荣昌北": "Rongchang North",
    "永川": "Yongchuan", "永川东": "Yongchuan East", "合川": "Hechuan",
    "合川东": "Hechuan East", "南川": "Nanchuan", "南川北": "Nanchuan North",
    "綦江": "Qijiang", "綦江东": "Qijiang East", "铜梁": "Tongliang",
    "潼南": "Tongnan", "璧山": "Bishan", "黔江": "Qianjiang",
    "石家庄": "Shijiazhuang", "保定": "Baoding", "保定东": "Baoding East",
    "唐山": "Tangshan", "唐山北": "Tangshan North", "秦皇岛": "Qinhuangdao",
    "邯郸": "Handan", "邯郸东": "Handan East", "邢台": "Xingtai", "邢台东": "Xingtai East",
    "沧州": "Cangzhou", "沧州西": "Cangzhou West", "廊坊": "Langfang",
    "廊坊北": "Langfang North", "承德": "Chengde", "承德南": "Chengde South",
    "张家口": "Zhangjiakou", "张家口南": "Zhangjiakou South", "衡水": "Hengshui",
    "衡水北": "Hengshui North", "定州": "Dingzhou", "定州东": "Dingzhou East",
    "涿州": "Zhuozhou", "涿州东": "Zhuozhou East", "高碑店": "Gaobeidian",
    "高碑店东": "Gaobeidian East", "沧州": "Cangzhou",
    "东胜": "Dongsheng", "东胜西": "Dongsheng West", "东胜东": "Dongsheng East",
    "准格尔": "Jungar", "薛家湾": "Xuejiawan", "托克托": "Tuoketuo",
    "萨拉齐": "Salaqi", "包头北": "Baotou North", "乌拉山西": "Urad West",
    "磴口": "Dengkou", "巴彦高勒": "Bayangaole", "乌海东": "Wuhai East",
    "吉兰泰": "Jilantai", "额济纳": "Ejina", "策克": "Ceke",
}

# 2026-01 英文站名按 12306 station_name.js、中文/英文维基百科车站条目审校后的修正。
PLACE_EN_OVERRIDES.update({
    "海拉尔": "Hailar",
    "海拉尔东": "Hailar East",
    "乌兰浩特": "Ulanhot",
    "巴彦浩特": "Bayanhot",
    "阿尔山": "Arxan",
    "东兴市": "Dongxingshi",
    "白旗": "Baiqi",
    "红旗": "Hongqi",
    "红旗所": "Hongqi Block Post",
    "沙后所": "Shahousuo",
    "镇江关": "Zhenjiangguan",
    "长寿湖": "Changshouhu",
    "吴圩机场": "Wuxu Airport",
    "珠海长隆": "Zhuhai Chimelong",
})

# 人工条目沿用旧别名时，按官方拼音/维基百科英文名修正搜索别名。
PLACE_ALIAS_OVERRIDES: dict[str, str] = {
    "佛山": "foshan",
    "佛山西": "foshanxi",
    "厦门": "xiamen",
    "厦门北": "xiamenbei",
    "厦门高崎": "xiamengaoqi",
    "都匀": "duyun",
    "都匀东": "duyundong",
    "长寿": "changshou",
    "长寿北": "changshoubei",
    "长寿湖": "changshouhu",
    "吴圩机场": "wuxujichang",
    "巴彦高勒": "bayangaole",
    "弥勒": "mile",
    "广州长隆": "guangzhouchanglong",
    "珠海长隆": "zhuhaichanglong",
    "褚家湾": "zhujiawan",
    "铅山西": "yanshanxi",
}

# 单字地名读音（覆盖 pypinyin 单字默认读音，多字词组仍由 PHRASE_PINYIN 优先）。
PLACE_CHAR_PINYIN: dict[str, str] = {
    "长": "chang",
    "都": "du",
    "佛": "fo",
    "勒": "le",
    "棱": "ling",
    "什": "shi",
    "茜": "xi",
    "峙": "shi",
    "刹": "cha",
    "涌": "chong",
    "曾": "zeng",
    "仇": "qiu",
    "厦": "xia",
}

# 日文惯用名 / 少数民族片假名 / 港澳台覆盖。
PLACE_JA_OVERRIDES: dict[str, str] = {
    "香港": "香港", "香港西九龙": "香港西九龍", "香港红磡": "紅磡", "红磡": "紅磡",
    "九龙": "九龍", "香港边界": "香港境界", "澳门": "マカオ",
    "台北": "台北", "高雄": "高雄", "台中": "台中", "台南": "台南",
    "花莲": "花蓮", "台东": "台東", "新北": "新北", "桃园": "桃園",
    "新竹": "新竹", "嘉义": "嘉義",
    "哈尔滨": "ハルビン", "哈尔滨西": "ハルビン西", "哈尔滨北": "ハルビン北",
    "哈尔滨东": "ハルビン東", "齐齐哈尔": "チチハル", "齐齐哈尔南": "チチハル南",
    "牡丹江": "牡丹江", "佳木斯": "佳木斯", "大庆": "大慶", "大庆东": "大慶東",
    "大庆西": "大慶西", "伊春": "伊春", "鸡西": "鶏西", "鹤岗": "鶴崗",
    "双鸭山": "双鴨山", "七台河": "七台河", "绥化": "綏化", "黑河": "黒河",
    "绥芬河": "綏芬河", "满洲里": "満洲里", "加格达奇": "ジャグダチ", "漠河": "モヘ",
    "牙克石": "ヤクシ", "根河": "根河", "扎兰屯": "ザラントン",
    "呼和浩特": "フフホト", "呼和浩特东": "フフホト東", "包头": "包頭",
    "包头东": "包頭東", "鄂尔多斯": "オルドス", "赤峰": "赤峰", "通辽": "通遼",
    "呼伦贝尔": "フルンボイル", "乌兰察布": "ウランチャブ", "锡林浩特": "シリンホト",
    "二连浩特": "エレンホト", "乌海": "烏海", "乌海西": "烏海西",
    "巴彦淖尔": "巴彦淖爾", "临河": "臨河", "阿巴嘎旗": "アバガ旗",
    "鄂尔多斯": "オルドス",
    "乌鲁木齐": "ウルムチ", "乌鲁木齐南": "ウルムチ南", "乌鲁木齐东": "ウルムチ東",
    "喀什": "カシュガル", "和田": "ホータン", "阿克苏": "アクス", "库尔勒": "コルラ",
    "吐鲁番": "トルファン", "吐鲁番北": "トルファン北", "哈密": "ハミ",
    "伊宁": "イーニン", "塔城": "塔城", "阿勒泰": "アルタイ", "克拉玛依": "カラマイ",
    "石河子": "石河子", "奎屯": "奎屯", "博乐": "ボルタラ", "阿拉山口": "アラ山口",
    "霍尔果斯": "ホルゴス", "鄯善": "鄯善", "若羌": "チャルクリク", "库车": "クチャ",
    "莎车": "ヤルカンド", "叶城": "葉城", "精河": "精河",
    "拉萨": "ラサ", "日喀则": "シガツェ", "林芝": "ニンツィ", "山南": "山南",
    "那曲": "ナクチュ", "昌都": "チャムド", "阿里": "ガリ", "格尔木": "ゴルムド",
    "德令哈": "デリンハ", "西宁": "西寧", "玉树": "玉樹", "同仁": "同仁",
    "吐鲁番": "トルファン",
    "延吉": "延吉", "延吉西": "延吉西", "图们": "図們", "图们北": "図們北",
    "珲春": "琿春", "敦化": "敦化", "长白山": "長白山",
    "凭祥": "憑祥", "东兴市": "東興", "磨憨（境）": "磨憨（国境）", "磨憨": "磨憨",
    "河口北": "河口北", "瑞丽": "瑞麗", "芒市": "芒市", "腾冲": "騰衝",
}

# 2027-01 对照日语铁道资料审校后的高置信度修正（见 out/notes/review-ja-*.md）。
PLACE_JA_OVERRIDES.update({
    '锡林浩特北': 'シリンホト北',
    '中川机场': '中川機場',
    '凤凰机场': '鳳凰機場',
    '双流机场': '双流機場',
    '吴圩机场': '呉圩機場',
    '大兴机场': '大興機場',
    '天府机场': '天府機場',
    '天河机场': '天河機場',
    '揭阳机场': '掲陽機場',
    '新郑机场': '新鄭機場',
    '正定机场': '正定機場',
    '江北机场': '江北機場',
    '河东机场': '河東機場',
    '深圳机场': '深圳機場',
    '珠海机场': '珠海機場',
    '观音机场': '観音機場',
    '遥墙机场': '遥墻機場',
    '青岛机场': '青島機場',
    '乌兰浩特': 'ウランホト',
    '巴彦浩特': 'バヤンホト',
    '海拉尔东': 'ハイラル東',
    '香格里拉': 'シャングリラ',
    '铁干里克': 'ティケンリク',
    '朱砂古镇': '朱砂古鎮',
    '乌兰胡同': '烏蘭胡同',
    '哈业胡同': '哈業胡同',
    '皂桷磅所': '皂桷磅信号場',
    '十里岩所': '十里岩信号場',
    '哈密东': 'ハミ東',
    '博乐东': 'ボルタラ東',
    '海拉尔': 'ハイラル',
    '额济纳': 'エジン',
    '东兴市': '東興市',
    '一步滩': '一歩灘',
    '二道岩': '二道岩',
    '白石岩': '白石岩',
    '牛河梁': '牛河梁',
    '沙后所': '沙後所',
    '三灶东': '三竈東',
    '谷城北': '谷城北',
    '阳谷东': '陽谷東',
    '岩会': '岩会',
    '岩山': '岩山',
    '龙岩': '竜岩',
    '庄里': '荘里',
    '沾益': '沾益',
    '辰溪': '辰渓',
    '咸塘': '咸塘',
    '谷城': '谷城',
    '阳谷': '陽谷',
})

# 多音字 / 地名词组拼音（小写音节序列）。
PHRASE_PINYIN: dict[str, str] = {
    "重庆": "chong qing", "长春": "chang chun", "长治": "chang zhi",
    "长沙": "chang sha", "长乐": "chang le", "长汀": "chang ting",
    "长白山": "chang bai shan", "长兴": "chang xing", "长阳": "chang yang",
    "朝阳": "chao yang", "朝鲜": "chao xian",
    "六安": "lu an", "单县": "shan xian", "大城": "dai cheng",
    "蚌埠": "beng bu", "亳州": "bo zhou", "鄯善": "shan shan",
    "歙县": "she xian", "黟县": "yi xian", "铅山": "yan shan",
    "台州": "tai zhou", "丽水": "li shui", "乐清": "yue qing",
    "乐山": "le shan", "乐平": "le ping", "乐至": "le zhi",
    "蔚县": "yu xian", "浚县": "xun xian", "泌阳": "bi yang",
    "柘城": "zhe cheng", "涡阳": "guo yang", "沈丘": "shen qiu",
    "犍为": "qian wei", "珙县": "gong xian", "筠连": "jun lian",
    "阆中": "lang zhong", "邛崃": "qiong lai", "什邡": "shi fang",
    "华蓥": "hua ying", "郫县": "pi xian", "郫都": "pi du",
    "都江堰": "du jiang yan", "峨眉山": "e mei shan",
    "曲阜": "qu fu", "东阿": "dong e", "冠县": "guan xian",
    "莘县": "shen xian", "单县": "shan xian", "成武": "cheng wu",
    "曹县": "cao xian", "济宁": "ji ning", "济源": "ji yuan",
    "济南": "ji nan", "济阳": "ji yang", "济徐": "ji xu",
    "阿城": "a cheng", "阿勒泰": "a le tai", "阿克苏": "a ke su",
    "阿巴嘎旗": "a ba ga qi", "阿荣旗": "a rong qi",
    "阿尔山": "a er shan", "阿图什": "a tu shi",
    "漠河": "mo he", "伯力": "bo li", "柏林": "bo lin",
    "海拉尔": "hai la er", "满洲里": "man zhou li",
    "扎赉诺尔": "zha lai nuo er", "牙克石": "ya ke shi",
    "加格达奇": "jia ge da qi", "图们": "tu men", "珲春": "hun chun",
    "伊春": "yi chun", "伊宁": "yi ning", "伊犁": "yi li",
    "吐鲁番": "tu lu fan", "乌鲁木齐": "wu lu mu qi",
    "库尔勒": "ku er le", "喀什": "ka shi", "和田": "he tian",
    "哈密": "ha mi", "喀纳斯": "ka na si",
    "乐昌": "le chang", "曲江": "qu jiang", "曲靖": "qu jing",
    "六盘水": "liu pan shui", "六枝": "liu zhi", "六库": "liu ku",
    "宿迁": "su qian", "宿州": "su zhou", "宿松": "su song",
    "亳州": "bo zhou", "涡阳": "guo yang", "蒙城": "meng cheng",
    "沁阳": "qin yang", "泌阳": "bi yang", "中牟": "zhong mu",
    "尉氏": "wei shi", "长葛": "chang ge", "禹州": "yu zhou",
    "西华": "xi hua", "扶沟": "fu gou", "淮阳": "huai yang",
    "滑县": "hua xian", "汤阴": "tang yin", "内黄": "nei huang",
    "杞县": "qi xian", "通许": "tong xu", "兰考": "lan kao",
    "民权": "min quan", "宁陵": "ning ling", "睢县": "sui xian",
    "夏邑": "xia yi", "永城": "yong cheng", "柘城": "zhe cheng",
    "鹿邑": "lu yi", "郸城": "dan cheng", "淮阳": "huai yang",
    "太康": "tai kang", "扶沟": "fu gou", "西华": "xi hua",
    "商水": "shang shui", "项城": "xiang cheng", "沈丘": "shen qiu",
    "新蔡": "xin cai", "平舆": "ping yu", "正阳": "zheng yang",
    "确山": "que shan", "泌阳": "bi yang", "遂平": "sui ping",
    "上蔡": "shang cai", "汝南": "ru nan", "西平": "xi ping",
}

# 2026-01 英文审校发现的多音字 / 地名特例（12306 官方拼音与维基百科车站条目）。
PHRASE_PINYIN.update({
    "长子": "zhang zi",
    "番禺": "pan yu",
    "泊头": "bo tou",
    "滑浚": "hua xun",
    "太姥山": "tai mu shan",
    "尉犁": "yu li",
    "莘庄": "xin zhuang",
    "冠豸山": "guan zhai shan",
    "牟平": "mu ping",
    "繁峙": "fan shi",
    "水茜": "shui xi",
    "麻涌": "ma chong",
    "南仇": "nan qiu",
    "褚家湾": "zhu jia wan",
    "吴圩": "wu xu",
    "北马圈子": "bei ma juan zi",
    "南堡": "nan pu",
    "双城堡": "shuang cheng pu",
    "兴泉堡": "xing quan bu",
    "平原堡": "ping yuan pu",
    "惠安堡": "hui an pu",
    "林盛堡": "lin sheng pu",
    "柴沟堡": "chai gou bu",
    "甜水堡": "tian shui bu",
    "白奎堡": "bai kui pu",
    "祁家堡": "qi jia pu",
    "红寺堡": "hong si bu",
    "通远堡": "tong yuan pu",
    "阳明堡": "yang ming bu",
    "吴堡": "wu bu",
    "三十里堡": "san shi li pu",
    "一间堡": "yi jian pu",
    "余粮堡": "yu liang pu",
    "大堡": "da pu",
    "羊堡": "yang pu",
    "堡子湾": "bu zi wan",
    "姚家窝堡": "yao jia wo pu",
    "田家窝堡": "tian jia wo pu",
    "大埔": "da pu",
    "宝坻": "bao di",
    "洪洞": "hong tong",
    "礼乐": "li yue",
})

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")


def load_tsv(path: Path) -> dict[str, list[str]]:
    rows: dict[str, list[str]] = {}
    if not path.is_file():
        return rows
    lines = path.read_text(encoding="utf-8").splitlines()
    for raw in lines[1:]:
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        cols = raw.split("\t")
        if cols and cols[0].strip():
            rows[cols[0].strip()] = cols
    return rows


def write_tsv(path: Path, header: list[str], rows: list[list[str]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write("\t".join(header) + "\n")
        for cols in rows:
            assert len(cols) == len(header), cols
            cleaned = [c.replace("\t", " ").replace("\r", "").replace("\n", " ").strip() for c in cols]
            handle.write("\t".join(cleaned) + "\n")


_pinyin_ready = False


def prepare_pinyin() -> None:
    global _pinyin_ready
    if _pinyin_ready:
        return
    import pypinyin

    phrases: dict[str, list[list[str]]] = {}
    for phrase, value in PHRASE_PINYIN.items():
        syllables = value.split()
        if len(syllables) == len(phrase):
            phrases[phrase] = [[s] for s in syllables]
    pypinyin.load_phrases_dict(phrases)
    _pinyin_ready = True


def split_words(text: str) -> list[str]:
    import jieba

    tokens = [t for t in jieba.lcut(text) if t.strip()]
    # 单字后缀（村镇庄县市区旗州山...）尽量并进前一个词，避免出现 "Sanyi Cun"。
    merged: list[str] = []
    for token in tokens:
        if merged and len(token) == 1 and re.match(r"[\u4e00-\u9fff]", token):
            merged[-1] += token
        else:
            merged.append(token)
    return merged or [text]


def syllable_join(syllables: list[str]) -> str:
    out = ""
    for syl in syllables:
        syl = syl.strip().lower()
        if not syl:
            continue
        if out and syl[0] in "aoe":
            out += "'"
        out += syl
    return out.replace("lv", "lü").replace("nv", "nü")


def pinyin_word(text: str) -> str:
    prepare_pinyin()
    from pypinyin import Style, lazy_pinyin

    if text in PHRASE_PINYIN:
        joined = syllable_join(PHRASE_PINYIN[text].split())
        return joined[:1].upper() + joined[1:]
    # 长词中可能包含多音字短语：逐词条替换后用 pypinyin 拼接。
    result = ""
    rest = text
    keys = sorted(PHRASE_PINYIN, key=len, reverse=True)
    while rest:
        hit = next((key for key in keys if rest.startswith(key)), None)
        if hit:
            piece = syllable_join(PHRASE_PINYIN[hit].split())
            if result and piece and piece[0] in "aoe":
                result += "'"
            result += piece
            rest = rest[len(hit):]
            continue
        char, rest = rest[0], rest[1:]
        if "\u4e00" <= char <= "\u9fff":
            read = PLACE_CHAR_PINYIN.get(char)
            if read:
                syls = [read]
            else:
                syls = lazy_pinyin(char, style=Style.NORMAL, errors="ignore")
            piece = syllable_join(syls) if syls else char
            if result and piece and piece[0] in "aoe":
                result += "'"
            result += piece
        else:
            result += char
    return result[:1].upper() + result[1:]


def pinyin_phrase(text: str) -> str:
    """用于构造英文站名：jieba 分词后每词拼音首字母大写，词间空格。"""
    parts = []
    for word in split_words(text):
        if any("\u4e00" <= ch <= "\u9fff" for ch in word):
            parts.append(pinyin_word(word))
        else:
            parts.append(word)
    return " ".join(p for p in parts if p)


def pinyin_alias(text: str) -> str:
    # 与英文列共用同一套多音字表，避免 jieba 切词导致别名与显示名不一致。
    return pinyin_word(text).replace(" ", "").replace("'", "").replace("–", "").lower()


def place_en(zh: str, all_places: set[str]) -> str:
    if zh in PLACE_EN_OVERRIDES:
        return PLACE_EN_OVERRIDES[zh]
    if zh.endswith("线路所") and len(zh) > 3:
        return place_en(zh[:-3], all_places) + " Block Post"
    for suffix, en in [
        ("东南", "Southeast"), ("西南", "Southwest"),
        ("东北", "Northeast"), ("西北", "Northwest"),
        ("东", "East"), ("西", "West"), ("南", "South"), ("北", "North"),
    ]:
        if zh.endswith(suffix) and len(zh) > len(suffix) and zh[: -len(suffix)] in all_places:
            return place_en(zh[: -len(suffix)], all_places) + " " + en
    if zh.endswith("机场") and len(zh) > 2:
        return place_en(zh[:-2], all_places) + " Airport"
    if zh.endswith("所") and len(zh) > 1:
        return place_en(zh[:-1], all_places) + " Block Post"
    # 非大站英文按产品约定用拼音连写（Xinjiekou），不按 jieba 分词拆成多个词。
    return pinyin_word(zh)


_opencc_ready = False
_converter = None


def ja_convert(text: str) -> str:
    global _opencc_ready, _converter
    if not _opencc_ready:
        import opencc

        _converter = opencc.OpenCC("s2t")
        _opencc_ready = True
    import opencc

    traditional = _converter.convert(text)
    return opencc.OpenCC("t2jp").convert(traditional)


def place_ja(zh: str) -> str:
    if zh in PLACE_JA_OVERRIDES:
        return PLACE_JA_OVERRIDES[zh]
    if zh.endswith("机场") and len(zh) > 2:
        base = zh[:-2]
        base = PLACE_JA_OVERRIDES.get(base, ja_convert(base))
        return base + "機場"
    if zh.endswith("所") and len(zh) > 1:
        base = zh[:-1]
        if base in PLACE_JA_OVERRIDES:
            base = PLACE_JA_OVERRIDES[base]
        else:
            base = ja_convert(base)
        return base + "信号場"
    return ja_convert(zh)


def gen_places(db: sqlite3.Connection, existing: dict[str, list[str]]) -> tuple[list[list[str]], dict[str, tuple[str, str]]]:
    names = [
        row[0]
        for row in db.execute(
            """SELECT name FROM (
                   SELECT station AS name FROM stations
                   UNION SELECT name FROM route_nodes
                   UNION SELECT city FROM city_nodes
               ) ORDER BY name"""
        )
    ]
    all_places = set(names)
    rows: list[list[str]] = []
    mapping: dict[str, tuple[str, str]] = {}
    for zh in names:
        en = place_en(zh, all_places)
        ja = place_ja(zh)
        # 已有手动条目优先保留（夹具 + 人工覆盖）；但显式覆盖表以脚本为准。
        manual = existing.get(zh)
        if manual and len(manual) >= 5 and manual[4].strip() == "manual":
            en = PLACE_EN_OVERRIDES.get(zh, manual[1].strip() or en)
            ja = PLACE_JA_OVERRIDES.get(zh, manual[2].strip() or ja)
            aliases = manual[3].strip()
            source = "manual"
        else:
            aliases = pinyin_alias(zh)
            source = "manual" if zh in PLACE_EN_OVERRIDES or zh in PLACE_JA_OVERRIDES else "rule"
        if zh in PLACE_ALIAS_OVERRIDES:
            aliases = PLACE_ALIAS_OVERRIDES[zh]
            source = "manual"
        rows.append([zh, en, ja, aliases, source])
        mapping[zh] = (en, ja)
    return rows, mapping


# ---------------------------------------------------------------------------
# 线路
# ---------------------------------------------------------------------------

LINE_SUFFIXES: list[tuple[str, str, str]] = [
    ("客专线", "Passenger-Dedicated Line", "旅客専用線"),
    ("高速线", "High-Speed Railway", "高速線"),
    ("城际线", "Intercity Railway", "都市間鉄道"),
    ("联络线", "Connecting Line", "連絡線"),
    ("直通线", "Through Line", "直通線"),
    ("外绕线", "Bypass Line", "外環線"),
    ("支线", "Branch Line", "支線"),
    ("环线", "Ring Line", "環状線"),
    ("货线", "Freight Line", "貨物線"),
    ("客专", "Passenger-Dedicated Line", "旅客専用線"),
    ("高铁", "High-Speed Railway", "高速鉄道"),
    ("城际", "Intercity Railway", "都市間鉄道"),
    ("铁路", "Railway", "鉄道"),
    ("联络", "Connecting Line", "連絡線"),
    ("联线", "Connecting Line", "連絡線"),
    ("疏解", "Relief Line", "疏解線"),
    ("轮渡", "Ferry", "連絡船"),
    ("环线", "Ring Line", "環状線"),
    ("高速", "High-Speed Railway", "高速線"),
    ("支线", "Branch Line", "支線"),
    ("环", "Ring Line", "環状線"),
    ("线", "Line", "線"),
    ("段", "Section", "区間"),
    ("联", "Connecting Line", "連絡線"),
]

# 日语线路名审校修正（高置信度字词/正式名修正）。
LINE_JA_OVERRIDES: dict[str, str] = {
    '周中联络线': '周中連絡線',
    '宜皂联络线': '宜皂連絡線',
    '京哈京沈段': '京哈京瀋区間',
    '京哈沈哈段': '京哈瀋哈区間',
    '京沈联络线': '京瀋連絡線',
    '沈丹客专线': '瀋丹旅客専用線',
    '沈佳沈敦段': '瀋佳瀋敦区間',
    '沈佳牡佳段': '瀋佳牡佳区間',
    '沈大高速线': '瀋大高速線',
    '沈金三渤段': '瀋金三渤区間',
    '京唐城际线': '京唐都市間鉄道',
    '京津城际线': '京津都市間鉄道',
    '广惠城际线': '広恵都市間鉄道',
    '广清城际线': '広清都市間鉄道',
    '广珠城际线': '広珠都市間鉄道',
    '广肇城际线': '広肇都市間鉄道',
    '昌九城际线': '昌九都市間鉄道',
    '武冈城际线': '武岡都市間鉄道',
    '武石城际线': '武石都市間鉄道',
    '湘潭城际线': '湘潭都市間鉄道',
    '珠机城际线': '珠機都市間鉄道',
    '穗深城际线': '穂深都市間鉄道',
    '郑机城际线': '鄭機都市間鉄道',
    '长株城际线': '長株都市間鉄道',
    '青荣城际线': '青栄都市間鉄道',
    '哈密西联络': 'ハミ西連絡線',
    '沪渝蓉武宜': '滬渝蓉高速鉄道武宜段',
    '龙岩西北线': '竜岩西北線',
    '武咸城际': '武咸都市間鉄道',
    '弥蒙高铁': '弥蒙高速鉄道',
    '粤海轮渡': '粤海連絡船',
    '沈吉铁路': '瀋吉鉄道',
    '沪宁沿江': '滬寧沿江高速鉄道',
    '咸铜线': '咸銅線',
    '昆玉线': '昆玉線',
    '干武线': '乾武線',
    '沈丹线': '瀋丹線',
    '沈大线': '瀋大線',
    '沈山线': '瀋山線',
}

LINE_EN_TRUNK: dict[str, str] = {
    "京广线": "Beijing–Guangzhou Railway",
    "京广高铁": "Beijing–Guangzhou HSR",
    "京沪线": "Beijing–Shanghai Railway",
    "京沪高速线": "Beijing–Shanghai HSR",
    "京九线": "Beijing–Kowloon Railway",
    "京哈线": "Beijing–Harbin Railway",
    "京包线": "Beijing–Baotou Railway",
    "京原线": "Beijing–Yuanping Railway",
    "京承线": "Beijing–Chengde Railway",
    "京通线": "Beijing–Tongliao Railway",
    "京张高速线": "Beijing–Zhangjiakou HSR",
    "京唐城际线": "Beijing–Tangshan Intercity Railway",
    "京雄城际": "Beijing–Xiong'an Intercity Railway",
    "沪昆线": "Shanghai–Kunming Railway",
    "沪昆高铁": "Shanghai–Kunming HSR",
    "沪昆高速线": "Shanghai–Kunming HSR",
    "沪宁高速": "Shanghai–Nanjing HSR",
    "沪宁高速线": "Shanghai–Nanjing HSR",
    "沪苏湖高铁": "Shanghai–Suzhou–Huzhou HSR",
    "陇海线": "Lianyungang–Lanzhou Railway",
    "兰新线": "Lanzhou–Xinjiang Railway",
    "兰新客专线": "Lanzhou–Xinjiang Passenger-Dedicated Line",
    "兰青线": "Lanzhou–Xining Railway",
    "青藏线": "Qinghai–Tibet Railway",
    "青藏铁路": "Qinghai–Tibet Railway",
    "哈大线": "Harbin–Dalian Railway",
    "哈大高铁": "Harbin–Dalian HSR",
    "沈大线": "Shenyang–Dalian Railway",
    "沈大高速线": "Shenyang–Dalian HSR",
    "哈齐客专线": "Harbin–Qiqihar Passenger-Dedicated Line",
    "哈牡客专": "Harbin–Mudanjiang Passenger-Dedicated Line",
    "哈佳线": "Harbin–Jiamusi Railway",
    "哈伊高铁": "Harbin–Yichun HSR",
    "连镇客专线": "Lianyungang–Zhenjiang Passenger-Dedicated Line",
    "徐兰高速线": "Xuzhou–Lanzhou HSR",
    "徐盐客专线": "Xuzhou–Yancheng Passenger-Dedicated Line",
    "徐连高铁": "Xuzhou–Lianyungang HSR",
    "成渝线": "Chengdu–Chongqing Railway",
    "成渝高速线": "Chengdu–Chongqing HSR",
    "成贵客专": "Chengdu–Guiyang Passenger-Dedicated Line",
    "成昆线": "Chengdu–Kunming Railway",
    "南昆线": "Nanning–Kunming Railway",
    "南昆客专线": "Nanning–Kunming Passenger-Dedicated Line",
    "贵广客专线": "Guiyang–Guangzhou Passenger-Dedicated Line",
    "贵南高铁": "Guiyang–Nanning HSR",
    "湘桂线": "Hunan–Guangxi Railway",
    "襄渝线": "Xiangyang–Chongqing Railway",
    "渝贵线": "Chongqing–Guiyang Railway",
    "渝怀线": "Chongqing–Huaihua Railway",
    "郑西客专": "Zhengzhou–Xi'an Passenger-Dedicated Line",
    "郑太客专线": "Zhengzhou–Taiyuan Passenger-Dedicated Line",
    "郑渝高铁": "Zhengzhou–Chongqing HSR",
    "济郑高铁": "Jinan–Zhengzhou HSR",
    "石太客专线": "Shijiazhuang–Taiyuan Passenger-Dedicated Line",
    "石济客专": "Shijiazhuang–Jinan Passenger-Dedicated Line",
    "大西高铁": "Datong–Xi'an HSR",
    "西成客专线": "Xi'an–Chengdu Passenger-Dedicated Line",
    "西康线": "Xi'an–Ankang Railway",
    "汉丹线": "Hankou–Danjiangkou Railway",
    "合九线": "Hefei–Jiujiang Railway",
    "合宁联络线": "Hefei–Nanjing Connecting Line",
    "合福高速线": "Hefei–Fuzhou HSR",
    "京港合安段": "Beijing–Hong Kong HSR (Hefei–Anqing Section)",
    "京港商合段": "Beijing–Hong Kong HSR (Shangqiu–Hefei Section)",
    "京港安九段": "Beijing–Hong Kong HSR (Anqing–Jiujiang Section)",
    "京港昌赣段": "Beijing–Hong Kong HSR (Nanchang–Ganzhou Section)",
    "京港赣深段": "Beijing–Hong Kong HSR (Ganzhou–Shenzhen Section)",
    "京港雄商段": "Beijing–Hong Kong HSR (Xiong'an–Shangqiu Section)",
    "京津城际线": "Beijing–Tianjin Intercity Railway",
    "京津城际": "Beijing–Tianjin Intercity Railway",
    "广深港香港": "Guangzhou–Shenzhen–Hong Kong Express Rail Link (Hong Kong Section)",
    "广深港福田": "Guangzhou–Shenzhen–Hong Kong Express Rail Link (Futian Section)",
    "广深港广深": "Guangzhou–Shenzhen–Hong Kong Express Rail Link (Guangzhou–Shenzhen Section)",
    "广珠城际线": "Guangzhou–Zhuhai Intercity Railway",
    "广珠线": "Guangzhou–Zhuhai Railway",
    "广深线": "Guangzhou–Shenzhen Railway",
    "广深港": "Guangzhou–Shenzhen–Hong Kong Express Rail Link",
    "广九线": "Guangzhou–Kowloon Railway",
    "广茂线": "Guangzhou–Maoming Railway",
    "广湛高铁": "Guangzhou–Zhanjiang HSR",
    "杭深线": "Hangzhou–Shenzhen Railway",
    "杭甬线": "Hangzhou–Ningbo Railway",
    "杭长高铁": "Hangzhou–Changsha HSR",
    "杭黄高铁": "Hangzhou–Huangshan HSR",
    "杭台高铁": "Hangzhou–Taizhou HSR",
    "杭温高铁": "Hangzhou–Wenzhou HSR",
    "杭昌高铁": "Hangzhou–Nanchang HSR",
    "阜淮线": "Fuyang–Huainan Railway",
    "淮南线": "Huainan Railway",
    "皖赣线": "Anhui–Jiangxi Railway",
    "宁启线": "Nanjing–Qidong Railway",
    "宁安城际": "Nanjing–Anqing Intercity Railway",
    "宁杭高速线": "Nanjing–Hangzhou HSR",
    "宁铜线": "Nanjing–Tongling Railway",
    "宁蓉线": "Nanjing–Chengdu Railway",
    "胶济线": "Qingdao–Jinan Railway",
    "胶济客专线": "Qingdao–Jinan Passenger-Dedicated Line",
    "蓝烟线": "Lancun–Yantai Railway",
    "胶新线": "Jiaozhou–Xinyi Railway",
    "新石线": "Xinxiang–Shijiusuo Railway",
    "邯长线": "Handan–Changzhi Railway",
    "邯济线": "Handan–Jinan Railway",
    "太中客专": "Taiyuan–Zhongwei Passenger-Dedicated Line",
    "南同蒲线": "South Tongpu Railway",
    "北同蒲线": "North Tongpu Railway",
    "京包线": "Beijing–Baotou Railway",
    "包兰线": "Baotou–Lanzhou Railway",
    "包西线": "Baotou–Xi'an Railway",
    "包神线": "Baotou–Shenmu Railway",
    "神朔线": "Shenmu–Shuozhou Railway",
    "大秦线": "Datong–Qinhuangdao Railway",
    "南疆线": "Southern Xinjiang Railway",
    "北疆线": "Northern Xinjiang Railway",
    "精霍线": "Jinghe–Khorgos Railway",
    "哈额线": "Hami–Ejin Railway",
    "临哈线": "Linhe–Hami Railway",
    # 2026-01 英文线路名按官方名称/英文维基百科审校后的修正。
    "咸铜线": "Xianyang–Tongchuan Railway",
    "沈丹线": "Shenyang–Dandong Railway",
    "沈丹客专线": "Shenyang–Dandong Passenger-Dedicated Line",
    "沈吉铁路": "Shenyang–Jilin Railway",
    "沈山线": "Shenyang–Shanhaiguan Railway",
    "干武线": "Gantang–Wuwei South Railway",
    "广惠城际线": "Guangzhou–Huizhou Intercity Railway",
    "广清城际线": "Guangzhou–Qingyuan Intercity Railway",
    "广肇城际线": "Guangzhou–Zhaoqing Intercity Railway",
    "昌九城际线": "Nanchang–Jiujiang Intercity Railway",
    "武冈城际线": "Wuhan–Huanggang Intercity Railway",
    "武咸城际": "Wuhan–Xianning Intercity Railway",
    "武石城际线": "Wuhan–Huangshi Intercity Railway",
    "穗深城际线": "Guangzhou–Shenzhen Intercity Railway",
    "郑机城际线": "Zhengzhou–Xinzheng Airport Intercity Railway",
    "长株城际线": "Changsha–Zhuzhou Intercity Railway",
    "湘潭城际线": "Changsha–Xiangtan Intercity Railway",
    "青荣城际线": "Qingdao–Rongcheng Intercity Railway",
    "弥蒙高铁": "Mile–Mengzi High-Speed Railway",
    "沪宁沿江": "Shanghai–Nanjing Riverside High-Speed Railway",
    "沪渝蓉武宜": "Shanghai–Chongqing–Chengdu HSR (Wuhan–Yichang Section)",
    "昆玉线": "Kunming–Yuxi Railway",
    "南广客专": "Nanning–Guangzhou Passenger-Dedicated Line",
    "三万线": "Sanjiang–Wansheng Line",
    "柳广线": "Liucun–Guang'anmen Line",
    "兰渝兰夏段": "Lanzhou East–Xiaguanying Section",
    "龙岩西北线": "Longyan Northwest Line",
    "周中联络线": "Zhoujialiang–Zhongchuan Airport Connecting Line",
    "宜皂联络线": "Yibin–Zaojuebang Connecting Line",
    "粤海轮渡": "Hai'an South–Haikou Train Ferry",
    "莞塘广线": "Dongguan–Tangxia–Guangzhou Line",
    "莞塘深线": "Dongguan–Tangxia–Shenzhen Line",
    "郑东西南线": "Zhengzhou East Southwest Line",
}


def gen_lines(
    db: sqlite3.Connection,
    existing: dict[str, list[str]],
    places: dict[str, tuple[str, str]],
) -> list[list[str]]:
    # 每条线路的端点站（按 seq）。
    endpoints: dict[str, tuple[str, str]] = {}
    for line_code, name in db.execute("SELECT line_code, line_name FROM lines"):
        stations = [
            row[0]
            for row in db.execute(
                "SELECT station FROM line_stations WHERE line_code=? ORDER BY seq",
                (line_code,),
            )
        ]
        if stations:
            # 跳过线路所作为端点时尽量找第一个实体站，避免 "X Block Post" 太啰嗦。
            body = [s for s in stations if not s.endswith("所")] or stations
            endpoints[name] = (body[0], body[-1])

    def suffix_of(name: str) -> tuple[str, str, str]:
        for zh, en, ja in LINE_SUFFIXES:
            if name.endswith(zh) and len(name) > len(zh):
                return zh, en, ja
        return "", "Line", "線"

    rows: list[list[str]] = []
    db_names = [r[0] for r in db.execute("SELECT DISTINCT line_name FROM lines ORDER BY line_name")]
    seen_names = set(db_names)
    for name in db_names:
        manual = existing.get(name)
        if manual and len(manual) >= 5 and manual[4].strip() == "manual":
            en = LINE_EN_TRUNK.get(name, manual[1].strip())
            rows.append(
                [name, en, manual[2].strip(), manual[3].strip(), "manual"]
            )
            continue
        suffix_zh, suffix_en, suffix_ja = suffix_of(name)
        prefix = name[: len(name) - len(suffix_zh)] if suffix_zh else name
        en = LINE_EN_TRUNK.get(name)
        if not en:
            first, last = endpoints.get(name, (prefix, prefix))
            first_en = places.get(first, (pinyin_phrase(first), ""))[0]
            last_en = places.get(last, (pinyin_phrase(last), ""))[0]
            if first_en == last_en or first == last:
                en = f"{first_en} {suffix_en}"
            else:
                en = f"{first_en}–{last_en} {suffix_en}"
        if suffix_zh:
            ja_prefix = place_ja(prefix)
            ja = ja_prefix + suffix_ja
        else:
            ja = ja_convert(name)
        # 日文线路名统一保留汉字 + 路线种别；避免重复出现「線線」。
        ja = ja.replace("線線", "線")
        if name in LINE_JA_OVERRIDES:
            ja = LINE_JA_OVERRIDES[name]
        rows.append([name, en, ja, "", "manual" if name in LINE_JA_OVERRIDES else "rule"])
    # 保留仅存在于夹具的 manual 条目（例如「测试线」），否则 fixture 覆盖率会掉。
    for name, manual in existing.items():
        if name not in seen_names and len(manual) >= 5 and manual[4].strip() == "manual":
            rows.append(
                [name, manual[1].strip(), manual[2].strip(), manual[3].strip(), "manual"]
            )
    rows.sort(key=lambda row: row[0])
    return rows


# ---------------------------------------------------------------------------
# 担当
# ---------------------------------------------------------------------------

BUREAU_EN: dict[str, str] = {
    "哈局": "Harbin Bureau", "哈尔滨局": "Harbin Bureau", "京局": "Beijing Bureau",
    "北京局": "Beijing Bureau", "上局": "Shanghai Bureau", "广铁": "Guangzhou Railway Group",
    "广州局": "Guangzhou Railway Group", "呼和局": "Hohhot Bureau", "兰州局": "Lanzhou Bureau",
    "济南局": "Jinan Bureau", "昆明局": "Kunming Bureau", "武汉局": "Wuhan Bureau",
    "青藏公司": "Qinghai–Tibet Railway", "乌局": "Urumqi Bureau", "沈局": "Shenyang Bureau",
    "太原局": "Taiyuan Bureau", "成都局": "Chengdu Bureau", "西安局": "Xi'an Bureau",
    "南宁局": "Nanning Bureau", "郑州局": "Zhengzhou Bureau", "南昌局": "Nanchang Bureau",
    "集通公司": "Jitong Railway Company", "金温公司": "Jinwen Railway Company",
    "香港铁路公司": "MTR Corporation", "哈尔滨局黑河公司": "Harbin Bureau · Heihe Company",
    "北京局阳泉站": "Beijing Bureau · Yangquan Station",
    "济南局威海地铁": "Jinan Bureau · Weihai Metro",
    "集通公司呼和段": "Jitong Railway · Hohhot Depot",
    "青藏公司西宁段": "Qinghai–Tibet Railway · Xining Depot",
}
BUREAU_JA: dict[str, str] = {
    "哈局": "ハルビン局", "哈尔滨局": "ハルビン局", "京局": "北京局", "北京局": "北京局",
    "上局": "上海局", "广铁": "広鉄", "广州局": "広州局", "呼和局": "フフホト局",
    "兰州局": "蘭州局", "济南局": "済南局", "昆明局": "昆明局", "武汉局": "武漢局",
    "青藏公司": "青蔵鉄道", "乌局": "ウルムチ局", "沈局": "瀋陽局",
    "太原局": "太原局", "成都局": "成都局", "西安局": "西安局", "南宁局": "南寧局",
    "郑州局": "鄭州局", "南昌局": "南昌局", "集通公司": "集通鉄道", "金温公司": "金温鉄路有限公司",
    "香港铁路公司": "香港鉄道（MTR）", "哈尔滨局黑河公司": "ハルビン局黒河会社",
    "北京局阳泉站": "北京局陽泉駅", "济南局威海地铁": "済南局威海地方鉄道",
    "集通公司呼和段": "集通鉄道フフホト車両基地",
    "青藏公司西宁段": "青蔵鉄道西寧車両基地",
}

CITY_EN: dict[str, str] = {
    "哈尔滨": "Harbin", "牡丹江": "Mudanjiang", "齐齐哈尔": "Qiqihar", "包头": "Baotou",
    "郑州": "Zhengzhou", "南昌": "Nanchang", "福州": "Fuzhou", "上海": "Shanghai",
    "南京": "Nanjing", "杭州": "Hangzhou", "合肥": "Hefei", "兰州": "Lanzhou",
    "银川": "Yinchuan", "陇西": "Longxi", "济南": "Jinan", "青岛": "Qingdao",
    "昆明": "Kunming", "武汉": "Wuhan", "襄阳": "Xiangyang", "西宁": "Xining",
    "北京": "Beijing", "天津": "Tianjin", "石家庄": "Shijiazhuang", "承德": "Chengde",
    "邯郸": "Handan", "阳泉": "Yangquan", "广九": "Guangzhou–Kowloon",
    "广州": "Guangzhou", "长沙": "Changsha", "海口": "Haikou", "乌鲁木齐": "Urumqi",
    "库尔勒": "Korla", "长春": "Changchun", "大连": "Dalian", "沈阳": "Shenyang",
    "太原": "Taiyuan", "成都": "Chengdu", "贵阳": "Guiyang", "重庆": "Chongqing",
    "西安": "Xi'an", "南宁": "Nanning", "呼和": "Hohhot",
}
CITY_JA: dict[str, str] = {
    "哈尔滨": "ハルビン", "牡丹江": "牡丹江", "齐齐哈尔": "チチハル", "包头": "包頭",
    "郑州": "鄭州", "南昌": "南昌", "福州": "福州", "上海": "上海", "南京": "南京",
    "杭州": "杭州", "合肥": "合肥", "兰州": "蘭州", "银川": "銀川", "陇西": "隴西",
    "济南": "済南", "青岛": "青島", "昆明": "昆明", "武汉": "武漢", "襄阳": "襄陽",
    "西宁": "西寧", "北京": "北京", "天津": "天津", "石家庄": "石家荘",
    "承德": "承徳", "邯郸": "邯鄲", "阳泉": "陽泉", "广九": "広九", "广州": "広州",
    "长沙": "長沙", "海口": "海口", "乌鲁木齐": "ウルムチ", "库尔勒": "コルラ",
    "长春": "長春", "大连": "大連", "沈阳": "瀋陽", "太原": "太原", "成都": "成都",
    "贵阳": "貴陽", "重庆": "重慶", "西安": "西安", "南宁": "南寧", "呼和": "フフホト",
}
DEPOT_SUFFIX_EN = [
    ("客运段", " Passenger Transport Depot"),
    ("车务段", " Train Operations Depot"),
    ("车辆段", " Rolling Stock Depot"),
    ("地铁", " Metro"),
    ("公司", " Company"),
    ("站", " Station"),
    ("段", " Depot"),
]
DEPOT_SUFFIX_JA = [
    ("客运段", "客運段"),
    ("车务段", "車務段"),
    ("车辆段", "車両基地"),
    ("地铁", "地方鉄道"),
    ("公司", "会社"),
    ("站", "駅"),
    ("段", "車両基地"),
]


def gen_company(name: str) -> tuple[str, str]:
    if name == "暂无":
        return "N/A", "なし"
    for prefix in sorted(BUREAU_EN, key=len, reverse=True):
        if name.startswith(prefix):
            rest = name[len(prefix):]
            en_bureau = BUREAU_EN[prefix]
            ja_bureau = BUREAU_JA[prefix]
            for zh, en_suf in DEPOT_SUFFIX_EN:
                if rest.endswith(zh):
                    city = rest[: len(rest) - len(zh)]
                    en_city = CITY_EN.get(city, pinyin_phrase(city))
                    ja_city = CITY_JA.get(city, ja_convert(city))
                    return en_bureau + " · " + en_city + en_suf, ja_bureau + ja_city + next(
                        j for z, j in DEPOT_SUFFIX_JA if z == zh
                    )
            return en_bureau, ja_bureau
    return pinyin_phrase(name), ja_convert(name)


def gen_companies(db: sqlite3.Connection, existing: dict[str, list[str]]) -> list[list[str]]:
    rows: list[list[str]] = []
    for name in [
        r[0]
        for r in db.execute(
            "SELECT DISTINCT company FROM duties WHERE company IS NOT NULL AND company<>'' ORDER BY company"
        )
    ]:
        en, ja = gen_company(name)
        rows.append([name, en, ja])
    return rows


# ---------------------------------------------------------------------------
# 编组
# ---------------------------------------------------------------------------

FORMATION_TOKENS: dict[str, tuple[str, str]] = {
    "集便": ("vacuum toilet", "真空式トイレ"),
    "双管供风": ("dual-pipe air supply", "二重管給気"),
    "单管供风": ("single-pipe air supply", "単管給気"),
    "双风管": ("dual air pipe", "二重給気管"),
    "单风管": ("single air pipe", "単一給気管"),
    "双管": ("dual pipe", "二重管"),
    "双管集便": ("dual-pipe vacuum toilet", "二重管真空式トイレ"),
    "直排": ("direct discharge", "直排式"),
    "直供电": ("direct power supply", "直通給電"),
    "自发电": ("self-generated power", "自家発電"),
    "新型空调": ("new air conditioning", "新空調"),
    "空调": ("air conditioning", "冷房"),
    "空调集便": ("air conditioning · vacuum toilet", "冷房・真空式トイレ"),
    "高峰线": ("peak-hour service", "ラッシュ時運転"),
    "周末线": ("weekend service", "週末運転"),
    "临客": ("extra train", "臨時列車"),
    "普速临客": ("ordinary extra train", "在来線臨時列車"),
    "隔日开行": ("operates every other day", "隔日運転"),
    "淡季停运列车": ("suspended in off-season", "閑散期運休列車"),
    "有高包": ("with deluxe compartment", "デラックス個室あり"),
    "软座": ("soft seat", "軟座"),
    "编组3节": ("3-car set", "3両編成"),
    "双管供风集便": ("dual-pipe air supply · vacuum toilet", "二重管給気・真空式トイレ"),
    "双管供风AC380V": ("dual-pipe air supply · AC380V", "二重管給気・AC380V"),
    "AC380V集便器": ("AC380V vacuum toilet", "AC380V真空式トイレ"),
    "直供600V": ("direct supply 600V", "直流供給600V"),
    "AC380V直供电": ("AC380V direct power supply", "AC380V直通給電"),
    "AC380V自发电": ("AC380V self-generated power", "AC380V自家発電"),
    "AC380V集便": ("AC380V vacuum toilet", "AC380V真空式トイレ"),
    "25G型DC600V": ("25G · DC600V", "25G型・DC600V"),
    "25T型DC600V": ("25T · DC600V", "25T型・DC600V"),
    "25G型AC380V": ("25G · AC380V", "25G型・AC380V"),
    "25G型AC380V集便": ("25G · AC380V · vacuum toilet", "25G型・AC380V・真空式トイレ"),
    "25G型AC380V双管供风集便": (
        "25G · AC380V · dual-pipe air supply · vacuum toilet",
        "25G型・AC380V・二重管給気・真空式トイレ",
    ),
    "25G型DC600V单双供风": (
        "25G · DC600V · single/dual-pipe air supply",
        "25G型・DC600V・単/二重管給気",
    ),
    "25G型DC48V直排": ("25G · DC48V · direct discharge", "25G型・DC48V・直排式"),
    "25G型AC380V双风管": ("25G · AC380V · dual air pipe", "25G型・AC380V・二重給気管"),
    "25G双管供风": ("25G · dual-pipe air supply", "25G・二重管給気"),
    "轮换担当": ("rotating operation", "輪番担当"),
    "轮流担当": ("rotating operation", "輪番担当"),
    "隔日担当": ("alternate-day operation", "隔日担当"),
    "交替担当": ("alternate operation", "交代担当"),
    "隔两日交替担当": ("alternates every two days", "2日おきに交代で担当"),
    "双管AC380V集便": ("dual-pipe AC380V vacuum toilet", "二重管・AC380V真空式トイレ"),
    "AC380V集便": ("AC380V vacuum toilet", "AC380V真空式トイレ"),
    "AC380V双风管": ("AC380V dual air pipe", "AC380V二重給気管"),
    "AC380V双管供风": ("AC380V dual-pipe air supply", "AC380V二重管給気"),
    "直供600V": ("direct supply 600V", "直流供給600V"),
    "BSP型软座": ("BSP soft seat", "BSP型軟座"),
    "海上轮渡调向": ("reversal on sea ferry (train ferry)", "海上フェリー（鉄道連絡船）で方向転換"),
    "五开": ("operates on", "運転日："),
    "开": ("operates", "運転"),
    "逢": ("on", "毎"),
    "南宁每周一、五开V3701/MR2次": (
        "Nanning operates V3701/MR2 on Mondays and Fridays",
        "南寧発 V3701/MR2 は月曜・金曜運転",
    ),
    "嘉林每周二、五开MR1/V3702次": (
        "Jialin operates MR1/V3702 on Tuesdays and Fridays",
        "嘉林発 MR1/V3702 は火曜・金曜運転",
    ),
    "南宁每周一": ("Nanning every Monday", "南寧 毎週月曜"),
    "嘉林每周二": ("Jialin every Tuesday", "嘉林 毎週火曜"),
    "S1012逢周一至周五开行": (
        "S1012 operates Monday–Friday",
        "S1012 は月曜〜金曜運転",
    ),
    "D6545/6次为周末线": ("D6545/6: weekend service", "D6545/6：週末運転"),
    "D9401/2次为高峰线": ("D9401/2: peak-hour service", "D9401/2：ラッシュ時運転"),
    "Z355/6次": ("train Z355/6", "Z355/6列車"),
    "G1549次南宁东": ("train G1549 · Nanning East", "G1549列車・南寧東"),
    "六开": ("operates on", "運転日："),
    "六": ("6", "6"),
    "五": ("5", "5"),
    "五开": ("operates on", "運転日："),
    "南宁每周一、五开V3701/MR2次、嘉林每周二、五开MR1/V3702次": (
        "Nanning operates V3701/MR2 on Mondays and Fridays; Jialin operates MR1/V3702 on Tuesdays and Fridays",
        "南寧発 V3701/MR2 は月曜・金曜運転、嘉林発 MR1/V3702 は火曜・金曜運転",
    ),
    "CR400AF-S型重联,G1549次南宁东、G1550次南宁调向。": (
        "CR400AF-S (coupled) · trains G1549/G1550 · reversal at Nanning East / Nanning",
        "CR400AF-S型・重連・G1549/G1550列車・南寧東・南寧で方向転換",
    ),
    "混编": ("mixed consist", "混編"),
    "25T型混编": ("25T mixed consist", "25T型混編"),
    "25G型混编": ("25G mixed consist", "25G型混編"),
    "25G型/25T型混编": ("25G/25T mixed consist", "25G型・25T型混編"),
    "25G型": ("25G", "25G型"),
    "25G": ("25G", "25G"),
    "25T型": ("25T", "25T型"),
    "25T": ("25T", "25T"),
    "25K型": ("25K", "25K型"),
    "25K": ("25K", "25K"),
    "25B型": ("25B", "25B型"),
    "25B": ("25B", "25B"),
    "25Z型": ("25Z", "25Z型"),
    "25DT混编": ("25DT mixed consist", "25DT混編"),
    "25K型和25Z型混编": ("25K/25Z mixed consist", "25K型・25Z型混編"),
    "庞巴迪BSP": ("Bombardier BSP", "ボンバルディアBSP"),
    "BSP型25T型": ("BSP 25T", "BSP型25T型"),
    "25T型BST": ("25T BST", "25T型BST"),
    "25T型BSP": ("25T BSP", "25T型BSP"),
    "25G型AC380V": ("25G · AC380V", "25G型・AC380V"),
    "25G型AC380V集便": ("25G · AC380V · vacuum toilet", "25G型・AC380V・真空式トイレ"),
    "25GAC380V集便": ("25G · AC380V · vacuum toilet", "25G・AC380V・真空式トイレ"),
    "S25K型双层": ("S25K double-deck", "S25K型二階建て"),
    "CRH380D非统型": ("CRH380D (non-standard)", "CRH380D（非統一型）"),
    "CRH380D非统型重联": ("CRH380D (non-standard, coupled)", "CRH380D（非統一型・重連）"),
    "CR200J3-C长编组型": ("CR200J3-C long consist", "CR200J3-C長編成"),
    "CR200J3-C长编组": ("CR200J3-C long consist", "CR200J3-C長編成"),
    "Q齐鲁1号文物研学列车": ("Qilu No. 1 cultural heritage study train", "斉魯1号文化財学習列車"),
    "好客山东·齐鲁1号文物研学列车": (
        "Hospitable Shandong · Qilu No. 1 cultural heritage study train",
        "好客山東・斉魯1号文化財学習列車",
    ),
    "好客山东·齐鲁1号旅游列车": (
        "Hospitable Shandong · Qilu No. 1 tourist train",
        "好客山東・斉魯1号観光列車",
    ),
    "隔日开行": ("operates every other day", "隔日運転"),
    "北京客运段": ("Beijing Passenger Transport Depot", "北京客運段"),
    "重庆客运段": ("Chongqing Passenger Transport Depot", "重慶客運段"),
    "贵阳客运段": ("Guiyang Passenger Transport Depot", "貴陽客運段"),
    "杭州客运段": ("Hangzhou Passenger Transport Depot", "杭州客運段"),
    "6为移动非遗车": ("Car 6: mobile intangible cultural heritage exhibition car", "6号車：移動無形文化遺産展示車"),
    "7为移动集市车": ("Car 7: mobile market car", "7号車：移動マルシェ車"),
    "4为学习车": ("Car 4: study car", "4号車：学習車"),
    "6为健康车": ("Car 6: health car", "6号車：健康車"),
    "YW12车为通勤车厢": ("YW12 car: commuter coach", "YW12号車：通勤車両"),
    "有高包": ("with deluxe compartment", "デラックス個室あり"),
    "双管供风": ("dual-pipe air supply", "二重管給気"),
    "单风电": ("single air pipe", "単一給気管"),
    "双管供风AC380V": ("dual-pipe air supply · AC380V", "二重管給気・AC380V"),
    "集中供电": ("centralized power supply", "集中給電"),
    "双管供风集便": ("dual-pipe air supply · vacuum toilet", "二重管給気・真空式トイレ"),
    "双管供风AC380V集便": (
        "dual-pipe air supply · AC380V · vacuum toilet",
        "二重管給気・AC380V・真空式トイレ",
    ),
    "隔日开行": ("operates every other day", "隔日運転"),
    "高包": ("deluxe compartment", "デラックス個室"),
    "手动塞拉门": ("manual plug door", "手動プラグドア"),
    "塞拉门": ("plug door", "プラグドア"),
    "残疾人车": ("accessible coach", "身障者対応車"),
    "行李车": ("baggage car", "荷物車"),
    "餐车": ("dining car", "食堂車"),
    "发电车": ("power car", "発電車"),
    "试验车": ("test car", "試験車"),
    "检测车": ("inspection car", "検測車"),
    "学习车": ("study car", "学習車"),
    "健康车": ("health car", "健康車"),
    "通勤车": ("commuter coach", "通勤車両"),
}

FREE_PHRASES: dict[str, tuple[str, str]] = {
    "哈尔滨客运段、威海桃威铁路有限公司隔日担当": (
        "Harbin Passenger Transport Depot / Weihai Taowei Railway Co., Ltd. (alternate days)",
        "ハルビン客運段・威海桃威鉄路有限公司（隔日担当）",
    ),
    "北京客运段、威海桃威铁路有限公司隔日担当": (
        "Beijing Passenger Transport Depot / Weihai Taowei Railway Co., Ltd. (alternate days)",
        "北京客運段・威海桃威鉄路有限公司（隔日担当）",
    ),
    "合肥，杭州客运段轮换担当": (
        "Hefei / Hangzhou Passenger Transport Depots (rotating)",
        "合肥・杭州客運段（輪番担当）",
    ),
    "贵阳客运段轮流担当": (
        "Guiyang Passenger Transport Depot (rotating)",
        "貴陽客運段（輪番担当）",
    ),
    "银川客运段隔两日交替担当": (
        "Yinchuan Passenger Transport Depot (alternate every two days)",
        "銀川客運段（隔日交代担当）",
    ),
    "达成公司托管担当": (
        "Operated under entrustment by Dacheng Company",
        "達成公司の受託運用",
    ),
    "联调联试": ("integrated testing", "総合試験"),
    "车底入库检修": ("rolling stock returns to depot for maintenance", "車両基地で検査",),
    "西宁站换高原车底": ("change to plateau rolling stock at Xining Station", "西寧駅で高原車両に変更"),
    "西宁站换车底": ("change rolling stock at Xining Station", "西寧駅で車両変更"),
    "重庆-西宁由成都客运段担当": (
        "Chongqing–Xining service operated by Chengdu Passenger Transport Depot",
        "重慶—西寧は成都客運段が担当",
    ),
    "西宁-拉萨由西宁客运段担当": (
        "Xining–Lhasa service operated by Xining Passenger Transport Depot",
        "西寧—ラサは西寧客運段が担当",
    ),
    "经霍尔果斯出入境": ("enters/exits via Khorgos", "ホルゴス経由で出入国"),
    "经阿拉山口出入境": ("enters/exits via Alashankou", "アラ山口経由で出入国"),
    "隔日开行": ("operates every other day", "隔日運転"),
    "每周一": ("every Monday", "毎週月曜"),
    "每周二": ("every Tuesday", "毎週火曜"),
    "每周三": ("every Wednesday", "毎週水曜"),
    "每周四": ("every Thursday", "毎週木曜"),
    "每周五": ("every Friday", "毎週金曜"),
    "每周六": ("every Saturday", "毎週土曜"),
    "每周日": ("every Sunday", "毎週日曜"),
    "逢周一至周五开行": ("operates Monday–Friday", "月曜〜金曜運転"),
    "逢周三停运": ("suspended on Wednesdays", "水曜運休"),
    "为周末线": ("weekend service", "週末運転"),
    "为高峰线": ("peak-hour service", "ラッシュ時運転"),
    "为移动非遗车": ("mobile intangible cultural heritage exhibition car", "移動無形文化遺産展示車"),
    "为移动集市车": ("mobile market car", "移動マルシェ車"),
    "为学习车": ("study car", "学習車"),
    "为健康车": ("health car", "健康車"),
    "有高包": ("with deluxe compartment", "デラックス個室あり"),
    "软座": ("soft seat", "軟座"),
    "直排": ("direct discharge", "直排式"),
    "集便": ("vacuum toilet", "真空式トイレ"),
    "第": ("", ""),
    "次": ("", ""),
    "为": (": ", "："),
}


def translate_text_tokens(text: str, places_map: dict[str, tuple[str, str]], *, ja: bool) -> str:
    """把单个编组 token 翻成 en 或 ja；无法命中时退到逐字符/地名。"""
    key = text.strip()
    if not key:
        return ""
    if key in FORMATION_TOKENS:
        return FORMATION_TOKENS[key][1 if ja else 0]
    if key in FREE_PHRASES:
        return FREE_PHRASES[key][1 if ja else 0]
    if key in places_map:
        return places_map[key][1 if ja else 0]
    # X调向 / X换向；支持前置车次号（如 K1302/3齐齐哈尔调向、V208/5次聊城调向）。
    match = re.match(r"^(.+?)(调向|换向)$", key)
    if match:
        locus = match.group(1).strip()
        train_prefix = ""
        train_match = re.match(r"^((?:[A-Za-z]?\d[\d/]*\s*)+次?)(.+)$", locus)
        if train_match and re.search(r"[\u4e00-\u9fff]", train_match.group(2)):
            train_prefix = train_match.group(1).strip()
            locus = train_match.group(2).strip()
        names = [part for part in re.split(r"[、,，/]", locus) if part]
        if ja:
            translated = "・".join(places_map.get(n, (None, ja_convert(n)))[1] for n in names)
            suffix = f"（{train_prefix}）" if train_prefix else ""
            return f"{translated}で方向転換{suffix}"
        translated = " / ".join(
            places_map.get(n, (pinyin_phrase(n), None))[0] for n in names
        )
        train_en = train_prefix.replace("次", "").strip()
        suffix = f" (train {train_en})" if train_en else ""
        return f"reversal at {translated}{suffix}"
    plain_model = re.match(r"^([A-Za-z0-9][A-Za-z0-9-]*)型$", key)
    if plain_model and any(ch.isdigit() for ch in plain_model.group(1)):
        model = plain_model.group(1)
        return f"{model}型" if ja else model
    # 车型 + 型 / 型重联 / 型长编组 / 型混编 / 型软座（如 CR400AF-S型重联、CR200J3-C长编组型）
    model_match = re.match(
        r"^([A-Z0-9][A-Za-z0-9-]*?)(?:型)?(重联|长编组|混编|软座|双层)$", key
    )
    if model_match and any(ch.isdigit() for ch in model_match.group(1)):
        model, kind = model_match.groups()
        kind_en = {
            "重联": "(coupled)",
            "长编组": "(long consist)",
            "混编": "mixed consist",
            "软座": "soft seat",
            "双层": "double-deck",
        }[kind]
        kind_ja = {
            "重联": "重連",
            "长编组": "長編成",
            "混编": "混編",
            "软座": "軟座",
            "双层": "二階建て",
        }[kind]
        if ja:
            return f"{model}型・{kind_ja}"
        return f"{model} {kind_en}"
    # 25G型DC600V 等长度混合型号
    if key.startswith("25"):
        model = key
        parts = []
        for pattern, en, ja_text in [
            (r"AC380V", "AC380V", "AC380V"),
            (r"DC600V", "DC600V", "DC600V"),
            (r"DC48V", "DC48V", "DC48V"),
            (r"集便", "vacuum toilet", "真空式トイレ"),
            (r"双管供风", "dual-pipe air supply", "二重管給気"),
            (r"单管供风", "single-pipe air supply", "単管給気"),
            (r"单双供风", "single/dual-pipe air supply", "単/二重管給気"),
            (r"双风管", "dual air pipe", "二重給気管"),
            (r"单风管", "single air pipe", "単一給気管"),
            (r"直排", "direct discharge", "直排式"),
            (r"直供电", "direct power supply", "直通給電"),
            (r"软座", "soft seat", "軟座"),
        ]:
            if re.search(pattern, model):
                parts.append(ja_text if ja else en)
                model = re.sub(pattern, "", model)
        if parts:
            head = model.replace("型", "")
            if ja:
                return "・".join([head + "型", *parts]) if head else "・".join(parts)
            return " · ".join([head, *parts]) if head else " · ".join(parts)
    weekday_match = re.match(r"^(.+?)逢周一至周五开行$", key)
    if weekday_match:
        prefix = weekday_match.group(1)
        items = [x for x in re.split(r"[、,，]", prefix) if x]
        translated = [
            translate_text_tokens(item, places_map, ja=ja) for item in items
        ]
        joined = "、".join(translated) if ja else ", ".join(translated)
        return f"{joined}：月曜〜金曜運転" if ja else f"{joined} · Monday–Friday"
    # 数字 + 次 / 车（含 Z355/6次、D6545/6次为周末线 等）
    match = re.match(r"^([A-Za-z0-9/]+)次(.*)$", key)
    if match:
        train, rest = match.groups()
        if rest:
            if rest.startswith("为"):
                rest_en = translate_text_tokens(rest[1:], places_map, ja=ja)
                return f"{train}: {rest_en}" if not ja else f"{train}：{rest_en}"
            rest_translated = translate_text_tokens(rest, places_map, ja=ja)
            if ja:
                return f"{train}列車・{rest_translated}"
            return f"train {train} · {rest_translated}"
        return f"train {train}" if not ja else f"{train}列車"
    # XX客运段轮换/隔日担当
    depot_match = re.match(
        r"^(.+?客运段)(轮换担当|轮流担当|隔日担当|交替担当|隔两日交替担当)$", key
    )
    if depot_match:
        base, mode = depot_match.groups()
        base_en = translate_text_tokens(base, places_map, ja=False)
        base_ja = translate_text_tokens(base, places_map, ja=True)
        mode_en = translate_text_tokens(mode, places_map, ja=False)
        mode_ja = translate_text_tokens(mode, places_map, ja=True)
        return f"{base_ja}（{mode_ja}）" if ja else f"{base_en} ({mode_en})"
    # 地名 + 客运段 / 站 / 公司
    for suffix, en_suf, ja_suf in [
        ("客运段", " Passenger Transport Depot", "客運段"),
        ("车务段", " Train Operations Depot", "車務段"),
        ("车辆段", " Rolling Stock Depot", "車両基地"),
        ("铁路有限公司", " Railway Co., Ltd.", "鉄路有限公司"),
        ("有限公司", " Co., Ltd.", "有限公司"),
        ("公司", " Company", "会社"),
        ("站", " Station", "駅"),
    ]:
        if key.endswith(suffix) and len(key) > len(suffix):
            base = key[: -len(suffix)]
            return places_map.get(base, (pinyin_phrase(base), ja_convert(base)))[1 if ja else 0] + ja_suf if ja else (
                places_map.get(base, (pinyin_phrase(base), ""))[0] + en_suf
            )
    # 每周一 ... etc already covered but with prefixes
    if "每周" in key:
        for day_zh, day_en, day_ja in [
            ("一", "Monday", "月曜"), ("二", "Tuesday", "火曜"), ("三", "Wednesday", "水曜"),
            ("四", "Thursday", "木曜"), ("五", "Friday", "金曜"), ("六", "Saturday", "土曜"),
            ("日", "Sunday", "日曜"),
        ]:
            if f"每周{day_zh}" in key:
                return (f"every {day_en}" if not ja else f"毎週{day_ja}")
    if "每周一至周五" in key or "周一至周五" in key:
        return "Monday–Friday" if not ja else "月曜〜金曜"
    # 最后尝试逐段替换可识别的结构词与地名
    result = key
    for zh, (en, ja_text) in sorted(
        {**FORMATION_TOKENS, **FREE_PHRASES}.items(), key=lambda kv: len(kv[0]), reverse=True
    ):
        if zh and zh in result:
            result = result.replace(zh, ja_text if ja else en)
    for zh in sorted(places_map, key=len, reverse=True):
        if zh and zh in result and zh != result:
            result = result.replace(zh, places_map[zh][1 if ja else 0])
    if re.search(r"[\u4e00-\u9fff]", result):
        # 兜底：未识别的中文说明保留原文（英文加 [zh] 标记不必要；转拼音更易读）。
        if ja:
            return ja_convert(result)
        return pinyin_phrase(result)
    return result


FULL_FORMATION_OVERRIDES: dict[str, tuple[str, str]] = {
    "CR400AF-S型重联,G1549次南宁东、G1550次南宁调向。": (
        "CR400AF-S (coupled) · trains G1549/G1550 · reversal at Nanning East / Nanning",
        "CR400AF-S型・重連・G1549/G1550列車・南寧東・南寧で方向転換",
    ),
}

FULL_FORMATION_OVERRIDES.update({
    '25G型,双管供风,DC600V，集便、吉林调向': ('25G · dual-pipe air supply · DC600V · vacuum toilet · reversal at Jilin', '25G型・二重管給気・DC600V・真空式トイレ・吉林で方向転換'),
    '25G型DC600V单双供风、集便': ('25G · DC600V · single/dual-pipe air supply · vacuum toilet', '25G型・DC600V・単/二重管給気・真空式トイレ'),
    '25G型DC600V，集便.衢州调向': ('25G · DC600V · vacuum toilet · reversal at Quzhou', '25G型・DC600V・真空式トイレ・衢州で方向転換'),
    '25G型，DC600V,集便,兰州、银川客运段隔两日交替担当': ('25G · DC600V · vacuum toilet · Lanzhou / Yinchuan Passenger Transport Depots (alternates every two days)', '25G型・DC600V・真空式トイレ・蘭州・銀川客運段（2日おきに交代で担当）'),
    '25G型，DC600V,集便，双风管，沈阳、集宁南,通辽调向': ('25G · DC600V · vacuum toilet · dual air pipe · reversal at Shenyang / Jining South / Tongliao', '25G型・DC600V・真空式トイレ・二重給気管・瀋陽・集寧南・通遼で方向転換'),
    '25G型，双管供风，DC600V,集便，重庆客运段、贵阳客运段轮流担当': ('25G · dual-pipe air supply · DC600V · vacuum toilet · Chongqing / Guiyang Passenger Transport Depots (rotating operation)', '25G型・二重管給気・DC600V・真空式トイレ・重慶客運段・貴陽客運段（輪番担当）'),
    '25T型,DC600V,双管供风,集便,广州白云,海上轮渡调向': ('25T · DC600V · dual-pipe air supply · vacuum toilet · Guangzhou Baiyun · reversal on sea ferry (train ferry)', '25T型・DC600V・二重管給気・真空式トイレ・広州白雲・海上フェリー（鉄道連絡船）で方向転換'),
    'CRH1A，K6582/79福州南调向、K6698福州调向': ('CRH1A · reversal at Fuzhou South (K6582/79) · reversal at Fuzhou (K6698)', 'CRH1A・福州南で方向転換（K6582/79）・K6698福州で方向転換'),
    'CRH5A,K7695、K7698/7次沈阳南调向': ('CRH5A · reversal at Shenyang South (K7695, K7698/7)', 'CRH5A・瀋陽南で方向転換（K7695、K7698/7次）'),
})


def gen_formation(formation: str, places_map: dict[str, tuple[str, str]]) -> tuple[str, str]:
    if formation in FULL_FORMATION_OVERRIDES:
        return FULL_FORMATION_OVERRIDES[formation]
    tokens = [t.strip() for t in re.split(r"[,，;；。\s]+", formation) if t.strip()]
    # 把「A,B,C调向」里紧邻的纯地名并入同一个调向短语。
    merged: list[str] = []
    for token in tokens:
        if re.search(r"调向$|换向$", token):
            while merged:
                prev = merged[-1]
                if prev.endswith("调向") or prev.endswith("换向"):
                    break
                if re.fullmatch(r"[\u4e00-\u9fff]+", prev) and (
                    prev in places_map
                    or prev.endswith(("东", "西", "南", "北", "所"))
                ):
                    merged.pop()
                    token = prev + "、" + token
                else:
                    break
        merged.append(token)
    tokens = merged
    en_parts = []
    ja_parts = []
    for token in tokens:
        en = translate_text_tokens(token, places_map, ja=False)
        ja = translate_text_tokens(token, places_map, ja=True)
        if en and en not in en_parts:
            en_parts.append(en)
        if ja and ja not in ja_parts:
            ja_parts.append(ja)
    en = " · ".join(en_parts) if en_parts else formation
    ja = "・".join(ja_parts) if ja_parts else ja_convert(formation)
    return en, ja


def gen_formations(
    db: sqlite3.Connection,
    existing: dict[str, list[str]],
    places_map: dict[str, tuple[str, str]],
) -> list[list[str]]:
    rows: list[list[str]] = []
    for formation in [
        r[0]
        for r in db.execute(
            "SELECT DISTINCT formation FROM duties WHERE formation IS NOT NULL AND formation<>'' ORDER BY formation"
        )
    ]:
        if all(ord(ch) < 128 for ch in formation):
            continue
        en, ja = gen_formation(formation, places_map)
        rows.append([formation, en, ja])
    return rows


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", type=Path, default=REPO_ROOT / "out" / "timetable" / "llt-timetable.sqlite")
    args = parser.parse_args()
    if not args.db.is_file():
        print(f"找不到数据库：{args.db}", file=sys.stderr)
        return 2
    db = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True)

    places_existing = load_tsv(OUT_DIR / "places.tsv")
    lines_existing = load_tsv(OUT_DIR / "lines.tsv")
    companies_existing = load_tsv(OUT_DIR / "companies.tsv")
    formations_existing = load_tsv(OUT_DIR / "formations.tsv")

    places, places_map = gen_places(db, places_existing)
    write_tsv(OUT_DIR / "places.tsv", ["ref", "en", "ja", "aliases", "source"], places)
    print(f"places: {len(places)}")

    lines = gen_lines(db, lines_existing, places_map)
    write_tsv(OUT_DIR / "lines.tsv", ["ref", "en", "ja", "aliases", "source"], lines)
    print(f"lines: {len(lines)}")

    companies = gen_companies(db, companies_existing)
    write_tsv(OUT_DIR / "companies.tsv", ["ref", "en", "ja"], companies)
    print(f"companies: {len(companies)}")

    formations = gen_formations(db, formations_existing, places_map)
    write_tsv(OUT_DIR / "formations.tsv", ["ref", "en", "ja"], formations)
    print(f"formations: {len(formations)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
