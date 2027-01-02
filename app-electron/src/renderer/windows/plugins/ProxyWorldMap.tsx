/**
 * 网络代理插件底景：纯离线黑白极简矢量世界地图（零外网瓦片、纯 `--lunac-*` 令牌）。
 * 根据活跃出口国家或节点名自动解析经纬度，点亮呼吸脉冲锚点并绘制贝塞尔流光连线。
 */

import { useMemo } from "react";

interface GeoPoint {
  code: string;
  city: string;
  lat: number;
  lon: number;
}

const ORIGIN_POINT: GeoPoint = { code: "CN", city: "LOCAL", lat: 31.2, lon: 121.5 };

const REGION_TABLE: ReadonlyArray<{ keys: string[]; point: GeoPoint }> = [
  { keys: ["hk", "hong kong", "香港", "港"], point: { code: "HK", city: "HONG KONG", lat: 22.3, lon: 114.2 } },
  { keys: ["tw", "taiwan", "台湾", "台北", "台"], point: { code: "TW", city: "TAIPEI", lat: 25.0, lon: 121.5 } },
  { keys: ["jp", "japan", "tokyo", "osaka", "日本", "东京", "大阪", "日"], point: { code: "JP", city: "TOKYO", lat: 35.7, lon: 139.7 } },
  { keys: ["sg", "singapore", "新加坡", "狮城", "坡"], point: { code: "SG", city: "SINGAPORE", lat: 1.35, lon: 103.8 } },
  { keys: ["kr", "korea", "seoul", "韩国", "首尔", "韩"], point: { code: "KR", city: "SEOUL", lat: 37.6, lon: 127.0 } },
  { keys: ["us", "usa", "united states", "america", "los angeles", "san jose", "seattle", "new york", "美国", "洛杉矶", "硅谷", "西雅图", "美"], point: { code: "US", city: "SAN JOSE", lat: 37.3, lon: -121.9 } },
  { keys: ["uk", "gb", "britain", "london", "英国", "伦敦", "英"], point: { code: "UK", city: "LONDON", lat: 51.5, lon: -0.1 } },
  { keys: ["de", "germany", "frankfurt", "德国", "法兰克福", "德"], point: { code: "DE", city: "FRANKFURT", lat: 50.1, lon: 8.7 } },
  { keys: ["nl", "netherlands", "amsterdam", "荷兰", "阿姆斯特丹"], point: { code: "NL", city: "AMSTERDAM", lat: 52.4, lon: 4.9 } },
  { keys: ["fr", "france", "paris", "法国", "巴黎"], point: { code: "FR", city: "PARIS", lat: 48.9, lon: 2.35 } },
  { keys: ["ca", "canada", "toronto", "vancouver", "加拿大", "温哥华"], point: { code: "CA", city: "VANCOUVER", lat: 49.3, lon: -123.1 } },
  { keys: ["au", "australia", "sydney", "澳大利亚", "澳洲", "悉尼"], point: { code: "AU", city: "SYDNEY", lat: -33.9, lon: 151.2 } },
  { keys: ["ch", "switzerland", "zurich", "瑞士", "苏黎世"], point: { code: "CH", city: "ZURICH", lat: 47.4, lon: 8.5 } },
  { keys: ["ru", "russia", "moscow", "俄罗斯", "莫斯科"], point: { code: "RU", city: "MOSCOW", lat: 55.8, lon: 37.6 } },
  { keys: ["tr", "turkey", "istanbul", "土耳其", "伊斯坦布尔"], point: { code: "TR", city: "ISTANBUL", lat: 41.0, lon: 29.0 } },
  { keys: ["in", "india", "mumbai", "印度", "孟买"], point: { code: "IN", city: "MUMBAI", lat: 19.1, lon: 72.9 } },
  { keys: ["my", "malaysia", "马来西亚", "马来"], point: { code: "MY", city: "KUALA LUMPUR", lat: 3.1, lon: 101.7 } },
  { keys: ["th", "thailand", "泰国", "曼谷"], point: { code: "TH", city: "BANGKOK", lat: 13.8, lon: 100.5 } },
  { keys: ["vn", "vietnam", "越南"], point: { code: "VN", city: "HANOI", lat: 21.0, lon: 105.8 } },
  { keys: ["ae", "uae", "dubai", "阿联酋", "迪拜"], point: { code: "AE", city: "DUBAI", lat: 25.2, lon: 55.3 } },
  { keys: ["br", "brazil", "巴西"], point: { code: "BR", city: "SAO PAULO", lat: -23.5, lon: -46.6 } },
];

/** 等距圆柱投影：lon [-180, 180] -> [0, 1000], lat [90, -90] -> [0, 500]。 */
function project(lat: number, lon: number): { x: number; y: number } {
  const x = ((lon + 180) / 360) * 1000;
  const y = ((90 - lat) / 180) * 500;
  return { x: Math.round(x * 10) / 10, y: Math.round(y * 10) / 10 };
}

function formatCoord(lat: number, lon: number): string {
  const ns = lat >= 0 ? "N" : "S";
  const ew = lon >= 0 ? "E" : "W";
  return `${Math.abs(lat).toFixed(1)}°${ns} ${Math.abs(lon).toFixed(1)}°${ew}`;
}

export function resolveGeoPoint(exitCountry?: string, nodeName?: string): GeoPoint | null {
  const combined = `${exitCountry ?? ""} ${nodeName ?? ""}`.trim().toLowerCase();
  if (!combined) return null;
  for (const row of REGION_TABLE) {
    if (row.keys.some((k) => combined.includes(k))) {
      return row.point;
    }
  }
  return null;
}

/** 精简离线黑白世界大洲矢量轮廓（Natural Earth 110m 简化多边形，零外网依赖）。 */
const CONTINENT_PATHS: ReadonlyArray<string> = [
  // North America
  "M 52 98 L 95 72 L 152 68 L 210 78 L 258 95 L 285 112 L 265 135 L 288 152 L 262 178 L 238 192 L 216 218 L 202 238 L 184 226 L 166 202 L 145 186 L 122 162 L 96 138 L 62 126 Z",
  // Greenland
  "M 318 42 L 372 34 L 404 52 L 388 86 L 352 96 L 322 76 Z",
  // South America
  "M 232 248 L 268 242 L 304 268 L 336 296 L 324 338 L 302 372 L 284 414 L 264 434 L 250 412 L 244 364 L 228 318 L 218 278 Z",
  // Europe
  "M 454 114 L 486 92 L 528 84 L 568 92 L 586 114 L 568 136 L 548 152 L 522 158 L 494 152 L 468 148 L 452 136 Z",
  // Africa
  "M 454 176 L 504 166 L 552 176 L 584 206 L 612 242 L 598 288 L 578 336 L 548 378 L 518 374 L 502 332 L 488 284 L 456 254 L 438 214 Z",
  // Asia
  "M 578 88 L 652 72 L 738 74 L 826 84 L 892 104 L 876 138 L 844 168 L 818 206 L 788 232 L 758 246 L 728 228 L 702 242 L 672 222 L 642 232 L 612 204 L 584 176 L 568 142 Z",
  // Japan / Maritime SE Asia
  "M 862 146 L 882 142 L 888 164 L 870 174 Z",
  "M 768 256 L 812 258 L 838 274 L 816 286 L 774 276 Z",
  // Australia & NZ
  "M 792 316 L 848 308 L 892 326 L 902 364 L 874 394 L 828 392 L 792 368 Z",
  "M 936 396 L 954 388 L 960 412 L 942 422 Z",
];

export interface ProxyWorldMapProps {
  running: boolean;
  exitCountry?: string;
  activeNodeName?: string;
  latencyLabel?: string;
  trafficBps?: number;
}

export function ProxyWorldMap({
  running,
  exitCountry,
  activeNodeName,
  latencyLabel,
  trafficBps = 0,
}: ProxyWorldMapProps) {
  const exitPoint = useMemo(
    () => resolveGeoPoint(exitCountry, activeNodeName),
    [exitCountry, activeNodeName],
  );
  const originXY = useMemo(() => project(ORIGIN_POINT.lat, ORIGIN_POINT.lon), []);
  const exitXY = useMemo(
    () => (exitPoint ? project(exitPoint.lat, exitPoint.lon) : null),
    [exitPoint],
  );

  const arcPath = useMemo(() => {
    if (!exitXY) return "";
    const mx = (originXY.x + exitXY.x) / 2;
    const dist = Math.hypot(exitXY.x - originXY.x, exitXY.y - originXY.y);
    const lift = Math.min(110, Math.max(24, dist * 0.28));
    const my = Math.min(originXY.y, exitXY.y) - lift;
    return `M ${originXY.x} ${originXY.y} Q ${mx} ${my} ${exitXY.x} ${exitXY.y}`;
  }, [originXY, exitXY]);

  const activeTraffic = running && trafficBps > 1024;

  return (
    <div
      className="lunac-proxy-map"
      data-testid="proxy-world-map"
      data-running={running ? "true" : "false"}
      aria-hidden="true"
    >
      <svg
        className="lunac-proxy-map__svg"
        viewBox="0 0 1000 500"
        preserveAspectRatio="xMidYMid slice"
      >
        {/* 极细黑白经纬网格 */}
        <g className="lunac-proxy-map__grid">
          {[100, 175, 250, 325, 400].map((y) => (
            <line key={`lat-${y}`} x1="0" y1={y} x2="1000" y2={y} />
          ))}
          {[125, 250, 375, 500, 625, 750, 875].map((x) => (
            <line key={`lon-${x}`} x1={x} y1="0" x2={x} y2="500" />
          ))}
        </g>

        {/* 黑白极简大洲轮廓 */}
        <g className="lunac-proxy-map__land">
          {CONTINENT_PATHS.map((d, idx) => (
            <path key={idx} d={d} />
          ))}
        </g>

        {/* 本地原点 */}
        <circle className="lunac-proxy-map__origin" cx={originXY.x} cy={originXY.y} r="3" />

        {/* 出口路径弧线与呼吸脉冲锚点 */}
        {exitXY && exitPoint ? (
          <g className="lunac-proxy-map__route" data-active={activeTraffic ? "true" : "false"}>
            {running ? <path className="lunac-proxy-map__arc" d={arcPath} /> : null}
            {running ? (
              <circle className="lunac-proxy-map__pulse" cx={exitXY.x} cy={exitXY.y} r="14" />
            ) : null}
            <circle className="lunac-proxy-map__beacon" cx={exitXY.x} cy={exitXY.y} r="4.5" />
            <text
              className="lunac-proxy-map__label"
              x={Math.min(820, exitXY.x + 10)}
              y={Math.max(28, exitXY.y - 8)}
            >
              {`${exitPoint.city} · ${formatCoord(exitPoint.lat, exitPoint.lon)}${
                latencyLabel && latencyLabel !== "—" ? ` · ${latencyLabel}` : ""
              }`}
            </text>
          </g>
        ) : null}
      </svg>
    </div>
  );
}
