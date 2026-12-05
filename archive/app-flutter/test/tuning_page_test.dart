// 调音页的最小回归：**桥接不可用时不假装成功**（页面上必须出现原因，而不是一片空白）。
//
// 为什么不测「拖一根推子会发 IPC」：这一页的所有数据都来自宿主（链 / 曲线 / 预设），
// 测试进程里没有 `lunac_core.dll` ⇒ 那条路只能靠真机验收（见 docs/acceptance-map.md）。
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/tuning.dart';
import 'package:lunac/search/tuning_page.dart';

void main() {
  testWidgets('调音页在没有桥接时如实报错', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(body: TuningPage(onClose: () {})),
      ),
    );
    await tester.pump();

    expect(find.text('调音'), findsOneWidget);
    // `readTuning()` 在测试进程里拿不到库 ⇒ 错误必须是「一句人话」，不是空页。
    // （正文与底部状态行会各出现一次，所以用 findsWidgets。）
    expect(find.text('桥接不可用'), findsWidgets);

    // 卸掉这一页（`initState` 起了 1.2s 轮询，不换成别的东西会留一个 pending timer）。
    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('关窗时补提交 120ms 内还没落盘的调音草稿', (tester) async {
    final drafts = <TuningDraft>[];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 1200,
            height: 700,
            child: TuningPage(
              onClose: () {},
              load: () => const TuningReply(
                ok: true,
                error: '',
                state: TuningState.empty,
              ),
              onCommit: drafts.add,
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    expect(find.byType(Slider), findsWidgets);

    // 只触发 onChanged（不触发 onChangeEnd）：这就是「拖动中」的节流态。
    final slider = tester.widget<Slider>(find.byType(Slider).first);
    slider.onChanged!(1.5);
    await tester.pump();
    expect(drafts, isEmpty, reason: '120ms 内还没有提交');

    // 在防抖窗口内关窗：dispose 必须把这次草稿补提交出去。
    await tester.pumpWidget(const SizedBox());
    expect(drafts, hasLength(1));
    expect(drafts.single.preampDb, 1.5);
  });

  testWidgets('拖增益推子（commit: false）也标脏，并在 dispose 时补提交（CMD-058）', (
    tester,
  ) async {
    final drafts = <TuningDraft>[];
    // `TuningState.empty` 既没有 kinds 也没有频段，`_addBand` 加出来的段
    // `usesGain == false`（增益推子是 null），拖不动。用一份真配置起手：
    // 一个 peaking 段 = 频率 / 增益竖拉条 / Q / 类型。
    const state = TuningState(
      enabled: true,
      preset: 'custom',
      presets: [],
      userPresets: [],
      kinds: [TuningKind(name: 'peaking', usesGain: true, order: 2)],
      preampDb: 0,
      bassDb: 0,
      trebleDb: 0,
      filters: [
        TuningFilter(kind: 'peaking', freqHz: 1000, gainDb: 0, q: 0.707),
      ],
      graphicEq: [],
      delayMs: 0,
      channelCopy: [],
      convolution: null,
      ifElse: [],
      channels: 2,
      condDb: [],
      response: TuningResponse.empty,
    );
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 1200,
            height: 700,
            child: TuningPage(
              onClose: () {},
              load: () => const TuningReply(ok: true, error: '', state: state),
              onCommit: drafts.add,
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    // 拖动中的增益推子 = `commit: false` 那条路（每次 mousemove 都走它）。
    // 频段的增益推子包在 RotatedBox 里（前几根横推子不是），用这个区分。
    final gainSlider = tester.widget<Slider>(
      find
          .descendant(
            of: find.byType(RotatedBox),
            matching: find.byType(Slider),
          )
          .first,
    );
    expect(gainSlider.min, -24);
    expect(gainSlider.max, 24);
    gainSlider.onChanged!(6.5);
    await tester.pump();
    expect(drafts, isEmpty, reason: '120ms 节流窗口里还没提交');

    // 立刻关窗：dispose 必须把这次拖动补提交出去（旧实现 `_dirty` 还是 false，
    // 这一下会丢，回来就是拖动前的值）。
    await tester.pumpWidget(const SizedBox());
    expect(drafts, hasLength(1));
    expect(drafts.single.filters, isNotEmpty);
    expect(drafts.single.filters.first.gainDb, closeTo(6.5, 1e-9));
  });

  testWidgets('声道槽选中项落盘，并在重开时还原（CMD-058）', (tester) async {
    final saved = <Map<String, dynamic>>[];
    Future<void> pumpPage() async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SizedBox(
              width: 1200,
              height: 700,
              child: TuningPage(
                onClose: () {},
                load: () => const TuningReply(
                  ok: true,
                  error: '',
                  state: TuningState.empty,
                ),
                loadSlot: () => saved.isEmpty ? null : saved.last,
                saveSlot: saved.add,
              ),
            ),
          ),
        ),
      );
      await tester.pump();
    }

    await pumpPage();
    // 「扬声器声道」区第一行是「全局」，第二行起是 L / R 声道槽。
    expect(find.text('全局'), findsWidgets);
    final left = find.text('L');
    expect(left, findsWidgets, reason: '要有声道槽可选');
    await tester.tap(left.first);
    await tester.pump();
    expect(saved, isNotEmpty, reason: '切槽要落盘');
    expect(saved.last['slot'], 1);

    // 关窗时再存一次（最后一次真值）。
    final countBeforeDispose = saved.length;
    await tester.pumpWidget(const SizedBox());
    expect(saved.length, greaterThan(countBeforeDispose));

    // 重开：还是上次那个槽（不是跳回「全局」）。
    await pumpPage();
    expect(saved.last['slot'], 1);
    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  test('曲线窗的缩放窗口按对数轴计算并夹在两端', () {
    // 20Hz–20kHz 的对数轴（log10）。
    final lo = math.log(20) / math.ln10;
    final hi = math.log(20000) / math.ln10;
    final full = hi - lo;

    // 不缩放 = 整条轴。
    final wide = zoomWindow(zoom: 1, center: 0.5, lo: lo, hi: hi);
    expect(wide.lo, closeTo(lo, 1e-9));
    expect(wide.hi, closeTo(hi, 1e-9));

    // 4× 居中：窗口宽度是整条轴的 1/4，中点仍在正中。
    final zoomed = zoomWindow(zoom: 4, center: 0.5, lo: lo, hi: hi);
    expect(zoomed.hi - zoomed.lo, closeTo(full / 4, 1e-9));
    expect((zoomed.lo + zoomed.hi) / 2, closeTo((lo + hi) / 2, 1e-9));

    // 靠边时按半宽夹住，不会露出轴外（滚轮一直往同一个方向推就会到这两个端点）。
    final left = zoomWindow(zoom: 4, center: 0, lo: lo, hi: hi);
    expect(left.lo, closeTo(lo, 1e-9));
    final right = zoomWindow(zoom: 4, center: 1, lo: lo, hi: hi);
    expect(right.hi, closeTo(hi, 1e-9));

    // 非法缩放（0 / 负数）按 1× 处理，不产生 NaN / 反向窗口。
    final broken = zoomWindow(zoom: 0, center: 0.5, lo: lo, hi: hi);
    expect(broken.lo.isFinite && broken.hi.isFinite, isTrue);
    expect(broken.hi - broken.lo, closeTo(full, 1e-9));
  });
}
