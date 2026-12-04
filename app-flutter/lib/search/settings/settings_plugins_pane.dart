part of '../settings_panel.dart';

/// 「插件」分区里的插件市场列表：合并行 / 进度行 / 单行磁贴 / 底部重新扫描。
extension _SettingsPluginsPane on _SettingsPanelState {
  /// 「能力包」管理段（CMD-115）：独立组件，`client` 由面板透传以便单测注入。
  Widget _buildCapabilityPackSection() =>
      CapabilityPackSection(client: widget.capabilityPackClient);

  List<Widget> _buildMarketRows() {
    final rows = <Widget>[];
    final installed = _marketInstalled;
    final message = _marketMessage;

    // v1 `buildPluginsPane`：分组标题下一行说明，列表末尾才是右对齐的「重新扫描」。
    rows.add(
      Row(
        children: [
          _hint('插件装在'),
          const SizedBox(width: 4),
          Expanded(child: _pathText(_dataPath(r'plugins\<id>'))),
        ],
      ),
    );
    rows.add(_hint('装谁 = 信任谁。'));
    if (message != null) {
      rows.add(
        Padding(
          padding: const EdgeInsets.only(top: 6),
          child: Text(
            message,
            style: TextStyle(
              color: _marketError ? LunacColors.danger : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ),
      );
    }
    final progress = _marketProgressRow();
    if (progress != null) {
      rows.add(progress);
    }
    if (installed == null) {
      // 桥接没加载 ⇒ 「已装 / 索引」都读不到，但内置插件是本地的、不需要桥接：
      // 照样列出来，别让用户（和单测）看到一个空市场。
      rows.add(
        Padding(
          padding: const EdgeInsets.only(top: 8),
          child: _hint('内置插件'),
        ),
      );
      for (final row in _builtinPluginRows()) {
        rows.add(_buildMarketRowTile(row));
      }
      rows.add(
        Padding(
          padding: EdgeInsets.only(top: 8),
          child: Text(
            '不可用（rust 桥接未加载）',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
          ),
        ),
      );
      rows.add(_marketRescanRow());
      return rows;
    }
    if (installed.error.isNotEmpty) {
      rows.add(
        Padding(
          padding: const EdgeInsets.only(top: 6),
          child: Text(
            installed.error,
            style: TextStyle(color: LunacColors.danger, fontSize: 11),
          ),
        ),
      );
    }
    final indexError = _marketIndex?.error ?? '';
    if (indexError.isNotEmpty) {
      rows.add(
        Padding(
          padding: const EdgeInsets.only(top: 6),
          child: Text(
            indexError,
            style: TextStyle(color: LunacColors.danger, fontSize: 11),
          ),
        ),
      );
    }

    final merged = _mergeMarketRows();
    if (merged.isEmpty && !_marketLoading) {
      rows.add(
        Padding(
          padding: EdgeInsets.only(top: 8),
          child: Text(
            '市场里还没有可安装的插件',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
          ),
        ),
      );
    }
    for (final row in merged) {
      rows.add(_buildMarketRowTile(row));
    }
    if (installed.dir.isNotEmpty) {
      rows.add(_hint('插件目录：${installed.dir}'));
    }
    rows.add(_marketRescanRow());
    return rows;
  }

  /// 安装进度条（v1「本次安装」那一行的等价物）：百分比 / 已下字节 / 暂停 / 取消。
  ///
  /// 没有活动下载时若有断点，也如实说明「点下载会接着下」—— 不假装在跑。
  Widget? _marketProgressRow() {
    final st = _marketState;
    if (!st.active) {
      if (_marketPending.isEmpty) {
        return null;
      }
      final names = _marketPending.map(_pendingName).join('、');
      return Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text(
          '有未完成的下载：$names —— 点「继续下载」接着下（重启不丢）',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
        ),
      );
    }
    final title = st.phase == 'extract'
        ? '解压'
        : switch (st.kind) {
            'deps' when st.index > 0 => '依赖 ${st.index}/${st.count}',
            'deps' => '依赖',
            _ => '插件包',
          };
    final who = st.id.isNotEmpty ? st.id : urlTail(st.url);
    final size = st.total > 0
        ? '${formatByteSize(st.downloaded)} / ${formatByteSize(st.total)}'
        : formatByteSize(st.downloaded);
    final pct = percentText(st.fraction);
    final label = st.paused
        ? '$title · $who · 已暂停 · $size'
        : '$title · $who · ${pct.isEmpty ? '下载中' : pct} · $size';
    return Padding(
      padding: const EdgeInsets.only(top: 8),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        decoration: BoxDecoration(
          color: LunacColors.background,
          border: Border.all(color: LunacColors.border),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    label,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: st.paused
                          ? LunacColors.textMuted
                          : LunacColors.text,
                      fontSize: 12,
                    ),
                  ),
                ),
                _settingsButton(st.paused ? '继续' : '暂停', _toggleMarketPause),
                _settingsButton('取消', _cancelMarketInstall),
              ],
            ),
            const SizedBox(height: 6),
            ClipRRect(
              borderRadius: BorderRadius.circular(2),
              child: LinearProgressIndicator(
                value: st.fraction,
                minHeight: 4,
                backgroundColor: LunacColors.border,
                valueColor: AlwaysStoppedAnimation<Color>(LunacColors.accent),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildMarketRowTile(_MarketRow row) {
    final busy = _marketBusyId == row.id;
    final pending = _pendingForRow(row);
    final pendingPct = pending?.fraction;
    final downloadLabel = pending != null
        ? (pendingPct == null
              ? '继续下载'
              : '继续下载 (${(pendingPct * 100).floor()}%)')
        : (row.update ? '更新' : (row.installed ? '重装' : '下载'));
    final meta = <String>[
      if (row.builtin)
        '内置'
      else ...[
        if (row.version.isNotEmpty) 'v${row.version}',
        if (!row.installed) '可安装' else if (!row.valid) '已损坏' else '已安装',
        if (row.installed && !row.enabled) '已停用',
        if (row.deps > 0) '依赖 ${row.deps} 个',
        if (row.permissions.isNotEmpty) '能力 ${row.permissions.join(' / ')}',
      ],
    ].join(' · ');

    return Padding(
      padding: const EdgeInsets.only(top: 8),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        decoration: BoxDecoration(
          color: LunacColors.background,
          border: Border.all(
            color: row.installed && !row.valid
                ? LunacColors.danger
                : LunacColors.border,
          ),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Row(
          children: [
            SizedBox(
              width: 22,
              child: row.icon.isEmpty
                  // `forbidden.md` §12：没有自带图标时用 `Icons`，不写 emoji。
                  ? Icon(
                      Icons.extension_outlined,
                      size: 15,
                      color: LunacColors.textDim,
                    )
                  : Text(
                      row.icon,
                      textAlign: TextAlign.center,
                      style: const TextStyle(fontSize: 15),
                    ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    row.name,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(color: LunacColors.text, fontSize: 13),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    row.description.isEmpty ? meta : '${row.description}｜$meta',
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 11,
                    ),
                  ),
                  if (row.error.isNotEmpty)
                    Padding(
                      padding: const EdgeInsets.only(top: 2),
                      child: Text(
                        row.error,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.danger,
                          fontSize: 11,
                        ),
                      ),
                    ),
                ],
              ),
            ),
            if (busy)
              Padding(
                padding: EdgeInsets.only(left: 8),
                child: Text(
                  '处理中…',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
                ),
              ),
            // 每行只留干净的按钮（CMD-052A）：下载 / 运行时 / 打开 / 卸载。
            // 「停用 · 补依赖 · 存储 · 工具链」整块撤掉 —— 后两个改由 AI 侧的工具
            // 直接调（CMD-052B），不再挂在市场行上。
            if (!row.builtin && row.url.isNotEmpty)
              _settingsButton(
                downloadLabel,
                _marketBusyId == null
                    ? () => _installMarket(
                        MarketIndexEntry(
                          id: row.id,
                          name: row.name,
                          description: row.description,
                          version: row.version,
                          url: row.url,
                          sha256: row.sha256,
                          icon: row.icon,
                          homepage: '',
                          keywords: const [],
                        ),
                      )
                    : null,
              ),
            if (!row.builtin && row.installed && row.valid && row.hasSidecar)
              _settingsButton('运行时', () => _openPluginRuntime(row.id)),
            // 内置插件没有窗口宿主（它就是个内嵌面板），所以「打开」交回主界面；
            // 已装插件开它自己的窗口。`local-model` 是内嵌模型，没有窗口。
            if (row.builtin ||
                (row.installed && row.valid && row.id != 'local-model'))
              _settingsButton(
                '打开',
                row.builtin
                    ? () => widget.onOpenPlugin?.call(row.id)
                    : () => _openPluginHostWindow(row.id, row.name),
                key: ValueKey('market-open-${row.id}'),
              ),
            if (!row.builtin && row.installed)
              _settingsButton(
                '卸载',
                _marketBusyId == null
                    ? () => _uninstallMarket(
                        InstalledPlugin(
                          id: row.id,
                          name: row.name,
                          description: row.description,
                          version: row.version,
                          icon: row.icon,
                          homepage: '',
                          dir: '',
                          entryPath: '',
                          valid: row.valid,
                          error: row.error,
                          deps: row.deps,
                          permissions: row.permissions,
                        ),
                      )
                    : null,
              ),
          ],
        ),
      ),
    );
  }

  /// 市场底部的「重新扫描」（v1 是列表末尾右对齐的一行）。
  Widget _marketRescanRow() {
    return Row(
      children: [
        _settingsButton(
          '从本地安装',
          _marketBusyId == null ? _installLocalPlugin : null,
        ),
        const SizedBox(width: 6),
        _settingsButton('市场源', _editMarketRegistry),
        const Spacer(),
        _settingsButton(
          _marketLoading ? '拉取中…' : '重新扫描',
          _marketLoading ? null : _loadMarket,
        ),
      ],
    );
  }
}
