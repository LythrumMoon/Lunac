// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  TurnChangedFilesDrawer,
  dedupeChangedFiles,
  type ChangedFile,
} from "../src/renderer/windows/chat/TurnChangedFilesDrawer";
import { TurnProcessCollapse } from "../src/renderer/windows/chat/TurnProcessCollapse";

afterEach(cleanup);

describe("TurnProcessCollapse", () => {
  it("renders zero child DOM nodes while collapsed", () => {
    const { container } = render(
      <TurnProcessCollapse count={3}>
        <div data-testid="heavy">heavy</div>
      </TurnProcessCollapse>,
    );
    expect(screen.getByText("执行过程 · 3 项")).toBeTruthy();
    expect(screen.queryByTestId("turn-process-content")).toBeNull();
    expect(container.querySelector('[data-testid="heavy"]')).toBeNull();
    expect(container.querySelectorAll(".lunac-turn-process__content").length).toBe(0);
  });

  it("mounts the children only after expanding and unmounts on collapse", () => {
    const { container } = render(
      <TurnProcessCollapse count={2}>
        <div data-testid="heavy">heavy</div>
      </TurnProcessCollapse>,
    );
    fireEvent.click(screen.getByRole("button", { name: /执行过程/ }));
    expect(container.querySelector('[data-testid="heavy"]')).not.toBeNull();
    expect(screen.getByTestId("turn-process-content")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /执行过程/ }));
    expect(container.querySelector('[data-testid="heavy"]')).toBeNull();
  });

  it("renders nothing when the count is zero", () => {
    const { container } = render(<TurnProcessCollapse count={0} />);
    expect(container.firstChild).toBeNull();
  });
});

const files: ChangedFile[] = [
  {
    path: "D:/proj/src/A.ts",
    status: "M",
    additions: 2,
    deletions: 1,
  },
  {
    path: "d:\\proj\\src\\a.ts",
    status: "A",
    additions: 5,
    deletions: 3,
  },
  {
    path: "D:/proj/src/b.ts",
    status: "D",
    additions: 0,
    deletions: 4,
  },
];

describe("TurnChangedFilesDrawer", () => {
  it("dedupes canonical variants and keeps the latest stats/status", () => {
    const merged = dedupeChangedFiles(files, "D:/proj");
    expect(merged).toHaveLength(2);
    expect(merged[0].path).toBe("D:/proj/src/A.ts");
    expect(merged[0].status).toBe("A");
    expect(merged[0].additions).toBe(5);
    expect(merged[0].deletions).toBe(3);
  });

  it("shows N files changed with aggregate +X -Y and M/A/D badges", () => {
    const onOpenFile = vi.fn();
    const { container } = render(
      <TurnChangedFilesDrawer files={files} workspace="D:/proj" onOpenFile={onOpenFile} />,
    );
    expect(screen.getByText("2 files changed")).toBeTruthy();
    const header = container.querySelector(".lunac-changed-files__header")!;
    expect(header.textContent).toContain("+5");
    expect(header.textContent).toContain("-7");

    const list = screen.getByTestId("changed-files-list");
    expect(list.querySelectorAll("li")).toHaveLength(2);
    expect(list.querySelector('[data-status="A"]')?.textContent).toBe("A");
    expect(list.querySelector('[data-status="D"]')?.textContent).toBe("D");

    fireEvent.click(screen.getByRole("button", { name: /D:\/proj\/src\/A.ts/ }));
    expect(onOpenFile).toHaveBeenCalledWith("D:/proj/src/A.ts");
  });

  it("stays lazy-collapsed by default for more than five files", () => {
    const many: ChangedFile[] = Array.from({ length: 6 }, (_, index) => ({
      path: `D:/proj/f${index}.ts`,
      status: "M" as const,
      additions: 1,
      deletions: 0,
    }));
    render(<TurnChangedFilesDrawer files={many} workspace="D:/proj" />);
    expect(screen.getByText("6 files changed")).toBeTruthy();
    expect(screen.queryByTestId("changed-files-list")).toBeNull();
  });

  it("renders nothing for an empty list", () => {
    const { container } = render(<TurnChangedFilesDrawer files={[]} />);
    expect(container.firstChild).toBeNull();
  });
});
