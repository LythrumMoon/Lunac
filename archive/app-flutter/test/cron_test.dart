// 定时任务薄层（`lib/platform/cron.dart`）的纯数据回归。
//
// 这里不测「调度能不能跑」—— 那在宿主（`rust/src/cron.rs` / core-agent 调度线程）。
// 测的是**前端读错数据后的表现**：字段缺失、类型不对、后端明说 unavailable，
// 前端都必须退化成可读的空态，而不是抛异常或画一排假 job。
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/cron.dart';

void main() {
  group('CronJob.fromJson', () {
    test('完整字段原样读入', () {
      final job = CronJob.fromJson({
        'id': 'job-1',
        'prompt': '每天汇总日志',
        'scheduleText': '每天 09:00',
        'enabled': true,
        'writeAccess': true,
        'autoDisabled': false,
        'lastStatus': 'ok',
        'lastSummary': '汇总完成',
        'lastError': '',
        'nextRunAtLocal': '2026-11-28 09:00',
        'runCount': 12,
        'failureCount': 1,
        'todayRuns': 2,
        'maxRunsPerDay': 12,
      });
      expect(job.id, 'job-1');
      expect(job.prompt, '每天汇总日志');
      expect(job.scheduleText, '每天 09:00');
      expect(job.enabled, isTrue);
      expect(job.writeAccess, isTrue);
      expect(job.autoDisabled, isFalse);
      expect(job.lastStatus, 'ok');
      expect(job.lastSummary, '汇总完成');
      expect(job.nextRunAtLocal, '2026-11-28 09:00');
      expect(job.runCount, 12);
      expect(job.failureCount, 1);
      expect(job.todayRuns, 2);
      expect(job.maxRunsPerDay, 12);
    });

    test('缺字段时全部退化为空串 / 0，enabled 默认为 true（老 cron.json 没有这一栏）', () {
      final job = CronJob.fromJson(const {});
      expect(job.id, '');
      expect(job.prompt, '');
      expect(job.scheduleText, '');
      expect(job.enabled, isTrue, reason: '没有 enabled 字段的历史记录必须照旧跑');
      expect(job.writeAccess, isFalse, reason: '写权限默认关，不能靠缺字段放开');
      expect(job.autoDisabled, isFalse);
      expect(job.lastStatus, '');
      expect(job.lastSummary, '');
      expect(job.lastError, '');
      expect(job.nextRunAtLocal, '');
      expect(job.runCount, 0);
      expect(job.failureCount, 0);
      expect(job.todayRuns, 0);
      expect(job.maxRunsPerDay, 0);
    });

    test('类型不对时不抛异常，按「没给」处理', () {
      final job = CronJob.fromJson(const {
        'id': 42,
        'prompt': null,
        'enabled': 'yes',
        'runCount': '12',
        'failureCount': true,
      });
      expect(job.id, '');
      expect(job.prompt, '');
      expect(job.enabled, isTrue, reason: '非布尔值不算「关掉」');
      expect(job.runCount, 0);
      expect(job.failureCount, 0);
    });

    test('enabled:false 与 autoDisabled:true 分开保留', () {
      final job = CronJob.fromJson(const {
        'id': 'job-2',
        'enabled': false,
        'autoDisabled': true,
        'lastError': '连续失败 3 次',
      });
      expect(job.enabled, isFalse);
      expect(job.autoDisabled, isTrue);
      expect(job.lastError, '连续失败 3 次');
    });
  });

  group('CronSnapshot / CronRunResult', () {
    test('空快照如实说 unavailable，而不是「没有任务」', () {
      expect(CronSnapshot.empty.ok, isFalse);
      expect(CronSnapshot.empty.reason, 'unavailable');
      expect(CronSnapshot.empty.schedulerAlive, isFalse);
      expect(CronSnapshot.empty.jobs, isEmpty);
    });

    test('失败结果保留宿主给的原因', () {
      const result = CronRunResult(ok: false, error: '桥接不可用');
      expect(result.ok, isFalse);
      expect(result.error, '桥接不可用');
    });
  });

  group('桥接缺失时的行为（测试进程没有 lunac_core.dll）', () {
    test('读列表返回空快照，不抛异常', () {
      final snapshot = readCronJobs();
      expect(snapshot.jobs, isEmpty);
      expect(snapshot.ok, isFalse);
      expect(snapshot.reason, 'unavailable');
    });

    test('runCronJobNow 在 isolate 里如返回失败原因', () async {
      final result = await runCronJobNow('job-does-not-exist');
      expect(result.ok, isFalse);
      expect(result.error, '桥接不可用');
    });

    test('setCronEnabled / setCronWriteAccess 同样如实失败', () async {
      final enabled = await setCronEnabled('job-x', true);
      expect(enabled.ok, isFalse);
      expect(enabled.error, '桥接不可用');

      final write = await setCronWriteAccess('job-x', true);
      expect(write.ok, isFalse);
      expect(write.error, '桥接不可用');
    });

    test('启动调度 / 置忙态在无桥时静默返回', () {
      // 三个都是「没有桥就什么都不做」的幂等入口：抛异常会让 App 启动就崩。
      expect(startCronScheduler, returnsNormally);
      expect(() => setCronBusy(true), returnsNormally);
      expect(() => setCronBusy(false), returnsNormally);
    });
  });
}
