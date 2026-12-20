import type { Models as Schema } from "../lib/api";
import { formatTime } from "../lib/fields";

type Commit = Schema["CommitView"];

const signatureText: Record<string, string> = {
  G: "已验证",
  B: "签名无效",
  U: "未知密钥",
  X: "密钥过期",
  Y: "密钥已过期",
  R: "密钥已吊销",
  N: "未签名",
};

const laneColors = [
  "#2563eb",
  "#16a34a",
  "#ea580c",
  "#9333ea",
  "#dc2626",
  "#0891b2",
];

function layout(commits: Commit[]) {
  const lanes: (string | null)[] = [];
  return commits.map((commit) => {
    const before = [...lanes];
    let lane = lanes.indexOf(commit.oid);
    if (lane === -1) {
      lane = lanes.indexOf(null);
      if (lane === -1) {
        lane = lanes.length;
        lanes.push(null);
      }
    }
    lanes[lane] = null;
    const parentLanes: number[] = [];
    for (const parent of commit.parents) {
      let parentLane = lanes.indexOf(parent);
      if (parentLane === -1) {
        if (parentLanes.length === 0 && lanes[lane] === null) {
          parentLane = lane;
        } else {
          parentLane = lanes.indexOf(null);
          if (parentLane === -1) {
            parentLane = lanes.length;
            lanes.push(null);
          }
        }
        lanes[parentLane] = parent;
      }
      parentLanes.push(parentLane);
    }
    const after = [...lanes];
    return {
      commit,
      lane,
      before,
      after,
      parentLanes,
      maxLanes: Math.max(before.length, after.length, lane + 1),
    };
  });
}

export function CommitGraph({ commits }: { commits: Commit[] }) {
  const rows = layout(commits);
  return (
    <div className="record-table">
      <table>
        <thead>
          <tr>
            <th>提交图</th>
            <th>提交</th>
            <th>说明</th>
            <th>作者</th>
            <th>时间</th>
            <th>签名</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => {
            const width = Math.max(24, row.maxLanes * 18 + 4);
            const x = (lane: number) => lane * 18 + 9;
            return (
              <tr key={row.commit.oid}>
                <td>
                  <svg width={width} height={36} aria-hidden="true">
                    {Array.from({ length: row.maxLanes }, (_, lane) => (
                      <g key={`${row.commit.oid}-lane-${lane}`}>
                        {row.before[lane] != null && (
                          <line
                            x1={x(lane)}
                            y1={0}
                            x2={x(lane)}
                            y2={18}
                            stroke={laneColors[lane % laneColors.length]}
                            strokeWidth={2}
                          />
                        )}
                        {row.after[lane] != null && (
                          <line
                            x1={x(lane)}
                            y1={18}
                            x2={x(lane)}
                            y2={36}
                            stroke={laneColors[lane % laneColors.length]}
                            strokeWidth={2}
                          />
                        )}
                      </g>
                    ))}
                    {row.commit.parents.map((parent, index) => {
                      const parentLane = row.parentLanes[index];
                      return parentLane === row.lane ? null : (
                        <line
                          key={`${parent}-${parentLane}`}
                          x1={x(row.lane)}
                          y1={18}
                          x2={x(parentLane)}
                          y2={36}
                          stroke={laneColors[parentLane % laneColors.length]}
                          strokeWidth={2}
                        />
                      );
                    })}
                    <circle
                      cx={x(row.lane)}
                      cy={18}
                      r={5}
                      fill={laneColors[row.lane % laneColors.length]}
                    />
                  </svg>
                </td>
                <td className="mono">{row.commit.oid.slice(0, 10)}</td>
                <td>{row.commit.subject}</td>
                <td>{row.commit.author}</td>
                <td>{formatTime(row.commit.authored_at)}</td>
                <td title={row.commit.signer || undefined}>
                  {signatureText[row.commit.signature] ??
                    row.commit.signature ??
                    "—"}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {commits.length === 0 && <p className="text-center p-10 muted">暂无提交</p>}
    </div>
  );
}
