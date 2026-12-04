// CMD-030（P2 §3.1）：从 `music_panel.dart` 抽出的 Spotify 在线库弹层。
//
// `part of '../music_panel.dart';` —— 私有类（`_SpotifySheet` / `_SpotifySheetState`）
// 必须仍在同一个 library 里，才拿得到宿主面板的私有成员与 `LunacButton` 等单文件 import。

part of '../music_panel.dart';

/// Spotify 在线库弹层（v1 `music.ts` 在线面板的等价入口）。
///
/// 只做「让用户能真的用起来」的那几项：授权 / 断开、播放控制、歌单、搜索、设备接管。
/// **本机播放（librespot）已按用户 2026-11-19 的裁决移除**，不做假开关。
class _SpotifySheet extends StatefulWidget {
  const _SpotifySheet();

  @override
  State<_SpotifySheet> createState() => _SpotifySheetState();
}

class _SpotifySheetState extends State<_SpotifySheet> {
  SpotifyState _state = const SpotifyState();
  final TextEditingController _query = TextEditingController();
  List<Map<String, Object?>> _playlists = const [];
  List<Map<String, Object?>> _devices = const [];
  List<Map<String, Object?>> _results = const [];

  /// 「播放在哪」自动就位的结论（v1 `music_autoconfigure` 的那一句）。
  String _autoNote = '';

  /// 「你的音乐库」当前栏目（artists / albums / shows / top_artists / top_tracks）。
  String _libraryKind = '';

  /// 当前栏目里的条目（歌手 / 专辑 / 播客）。
  List<Map<String, Object?>> _library = const [];

  /// 点开条目后的曲目列（专辑曲目 / 歌手热门曲 / 播客单集）。
  List<Map<String, Object?>> _libraryTracks = const [];
  String _libraryTitle = '';

  Map<String, Object?>? _nowPlaying;
  String? _message;
  String? _playingUri;
  bool _busy = false;
  Timer? _poll;

  /// 「自己的 Client ID / 回调端口」编辑区是否展开（v1 `#music-setup-fields` 的收放）。
  bool _configOpen = false;
  final TextEditingController _clientIdText = TextEditingController();
  final TextEditingController _portText = TextEditingController();

  @override
  void initState() {
    super.initState();
    _refreshState();
    // 编辑框的初值只在开面板时取一次：轮询刷新状态时不能把用户正在输入的内容冲掉。
    _clientIdText.text = _state.builtin ? '' : _state.clientId;
    _portText.text = _state.port == 0 ? '' : '${_state.port}';
    if (_state.connected) {
      _loadPlaylists();
      _loadDevices();
      _loadNowPlaying();
    }
  }

  @override
  void dispose() {
    _poll?.cancel();
    _query.dispose();
    _clientIdText.dispose();
    _portText.dispose();
    super.dispose();
  }

  void _toast(String text) {
    if (mounted) {
      setState(() => _message = text);
    }
  }

  void _refreshState() {
    final state = readMusicSpotifyState();
    if (!mounted) {
      return;
    }
    setState(() => _state = state);
    if (state.connected) {
      _stopPolling();
    } else if (state.pending) {
      _startPolling();
    }
  }

  /// 授权在浏览器里完成：每 1.2s 读一次本地状态（只读配置文件，不联网）。
  void _startPolling() {
    if (_poll != null) {
      return;
    }
    _poll = Timer.periodic(const Duration(milliseconds: 1200), (_) {
      final state = readMusicSpotifyState();
      if (!mounted) {
        return;
      }
      setState(() => _state = state);
      if (state.connected) {
        _stopPolling();
        _toast('已连接 Spotify');
        _loadPlaylists();
        _loadDevices();
        _loadNowPlaying();
      } else if (!state.pending) {
        _stopPolling();
      }
    });
  }

  void _stopPolling() {
    _poll?.cancel();
    _poll = null;
  }

  Future<void> _connect() async {
    if (_busy) {
      return;
    }
    setState(() {
      _busy = true;
      _message = null;
    });
    final reply = await connectMusicSpotify();
    if (!mounted) {
      return;
    }
    setState(() => _busy = false);
    if (!reply.ok) {
      _toast(reply.errorText.isEmpty ? '授权没有启动成功' : reply.errorText);
      _refreshState();
      return;
    }
    _toast('已在浏览器打开授权页；完成授权后这里会自动变成「已连接」');
    _refreshState();
  }

  /// 保存「自己的 Client ID / 回调端口」（v1 `#music-save` 那一颗按钮）。
  ///
  /// 换值会让宿主清掉旧令牌 —— 面板必须把这件事说清楚，否则用户会以为「保存后掉线」是 bug。
  Future<void> _saveConfig() async {
    if (_busy) {
      return;
    }
    final id = _clientIdText.text.trim();
    final port = int.tryParse(_portText.text.trim());
    if (id.isEmpty) {
      _toast('Client ID 不能为空');
      return;
    }
    if (port == null || port < 1024 || port > 65535) {
      _toast('端口要 1024–65535');
      return;
    }
    setState(() {
      _busy = true;
      _message = null;
    });
    final reply = await saveMusicSpotifyConfig(clientId: id, port: port);
    if (!mounted) {
      return;
    }
    setState(() => _busy = false);
    if (!reply.ok) {
      _toast(reply.errorText.isEmpty ? '保存失败' : reply.errorText);
      return;
    }
    _refreshState();
    _toast('已保存；换 Client ID / 端口会清掉旧令牌，需要重新授权');
  }

  Future<void> _disconnect() async {
    if (_busy) {
      return;
    }
    setState(() {
      _busy = true;
      _message = null;
    });
    final reply = await disconnectMusicSpotify();
    if (!mounted) {
      return;
    }
    setState(() {
      _busy = false;
      _playlists = const [];
      _devices = const [];
      _results = const [];
      _library = const [];
      _libraryTracks = const [];
      _libraryKind = '';
      _libraryTitle = '';
      _nowPlaying = null;
    });
    _toast(reply.ok ? '已断开 Spotify' : reply.errorText);
    _refreshState();
  }

  Future<void> _resumeApi() async {
    await callMusicSpotify(const {'action': 'resume'});
    _refreshState();
    _toast('已放开限流闸门');
  }

  /// 统一执行一个 action：失败就把**人话**显示出来（机器码在 `errorText` 里翻好）。
  Future<Object?> _call(Map<String, Object?> payload, {String? busyText}) async {
    if (_busy) {
      return null;
    }
    setState(() {
      _busy = true;
      if (busyText != null) {
        _message = busyText;
      }
    });
    final reply = await callMusicSpotify(payload);
    if (!mounted) {
      return null;
    }
    setState(() => _busy = false);
    if (!reply.ok) {
      _toast(reply.errorText.isEmpty ? '操作没有成功' : reply.errorText);
      if (reply.error.startsWith('ERR_RATE_LIMITED') ||
          reply.error == 'ERR_NOT_CONNECTED') {
        _refreshState();
      }
      return null;
    }
    return reply.data;
  }

  Future<void> _control(String what) async {
    await _call({'action': 'control', 'what': what});
    _loadNowPlaying();
  }

  Future<void> _loadNowPlaying() async {
    final data = await _call(const {'action': 'status'});
    if (!mounted) {
      return;
    }
    setState(() {
      _nowPlaying = data is Map ? Map<String, Object?>.from(data) : null;
    });
  }

  Future<void> _loadPlaylists() async {
    final data = await _call(const {'action': 'playlists'});
    if (!mounted || data is! Map) {
      return;
    }
    final items = data['items'];
    setState(() {
      _playlists = [
        for (final item in (items is List ? items : const []))
          if (item is Map) Map<String, Object?>.from(item),
      ];
    });
  }

  Future<void> _loadDevices() async {
    final data = await _call(const {'action': 'devices'});
    if (!mounted || data is! Map) {
      return;
    }
    final items = data['items'];
    setState(() {
      _devices = [
        for (final item in (items is List ? items : const []))
          if (item is Map) Map<String, Object?>.from(item),
      ];
    });
    // 一台设备都没有时，按 v1 的做法自动就位一次（只会触发一次：结论非空就不再进）。
    if (_devices.isEmpty && _autoNote.isEmpty) {
      await _autoconfigure();
    }
  }

  /// v1 `music_autoconfigure` 的 v2 等价物：把「播放在哪」定下来。
  ///
  /// 本机播放（librespot）已移除 ⇒ 只在现有设备里挑一台；没有设备时如实说明。
  Future<void> _autoconfigure() async {
    final data = await _call(
      const {'action': 'autoconfigure'},
      busyText: '正在选择播放设备…',
    );
    if (!mounted || data is! Map) {
      return;
    }
    final note = data['note'];
    setState(() => _autoNote = note is String ? note : '');
    // 转移之后设备列表的「活跃」标记会变，刷新一次让高亮对上。
    await _loadDevices();
  }

  /// v1 `spotify_set_play_mode`：顺序 / 随机 / 单曲循环。
  ///
  /// Spotify Web API 没有「智能随机」——它只是客户端的本地功能，这里不假装能做。
  Future<void> _setPlayMode(String mode) async {
    final data = await _call({'action': 'play_mode', 'mode': mode});
    if (data == null) {
      return;
    }
    _toast(switch (mode) {
      'shuffle' => '已切到随机播放',
      'repeat_one' => '已切到单曲循环',
      _ => '已切回顺序播放',
    });
  }

  /// 「你的音乐库」五个栏目（v1 `spotify_artists / albums / shows / top_*`）。
  Future<void> _loadLibrary(String kind) async {
    final data = await _call(
      {'action': 'library', 'kind': kind},
      busyText: '载入音乐库…',
    );
    if (!mounted || data is! Map) {
      return;
    }
    final items = data['items'];
    final tracks = data['tracks'];
    setState(() {
      _libraryKind = kind;
      _libraryTitle = _libraryLabel(kind);
      _libraryTracks = const [];
      _library = [
        for (final item in (items is List ? items : const []))
          if (item is Map) Map<String, Object?>.from(item),
      ];
      // 常听歌曲只有曲目，没有「条目」这一层。
      if (kind == 'top_tracks') {
        _libraryTracks = [
          for (final item in (tracks is List ? tracks : const []))
            if (item is Map) Map<String, Object?>.from(item),
        ];
      }
    });
  }

  /// 点开一个库条目 ⇒ 拉它的曲目列（专辑曲目 / 歌手热门曲 / 播客单集）。
  Future<void> _openLibraryItem(Map<String, Object?> item) async {
    final kind = item['kind'];
    final id = item['id'];
    if (kind is! String || id is! String) {
      return;
    }
    final data = await _call(
      {'action': 'item_tracks', 'kind': kind, 'id': id},
      busyText: '载入曲目…',
    );
    if (!mounted || data is! Map) {
      return;
    }
    final items = data['items'];
    setState(() {
      _libraryTitle = '${item['name'] ?? ''}';
      _libraryTracks = [
        for (final track in (items is List ? items : const []))
          if (track is Map) Map<String, Object?>.from(track),
      ];
    });
  }

  String _libraryLabel(String kind) => switch (kind) {
    'artists' => '关注的歌手',
    'albums' => '收藏的专辑',
    'shows' => '收藏的播客',
    'top_artists' => '最常听的歌手',
    'top_tracks' => '最常听的歌曲',
    _ => '音乐库',
  };

  Future<void> _playItem(Map<String, Object?> item) async {
    final uri = item['uri'];
    final context = item['context'];
    if (uri is String && uri.isNotEmpty) {
      await _call({'action': 'play', 'uri': uri});
      // 弹层可能在请求途中被关掉：之后不能再 setState（P1-4）。
      if (!mounted) {
        return;
      }
      setState(() => _playingUri = uri);
    } else if (context is String && context.isNotEmpty) {
      await _call({'action': 'play', 'context': context});
      if (!mounted) {
        return;
      }
      setState(() => _playingUri = context);
    }
    if (!mounted) {
      return;
    }
    _loadNowPlaying();
  }

  Future<void> _transfer(String deviceId) async {
    await _call({'action': 'transfer', 'device': deviceId});
    _loadDevices();
  }

  Future<void> _search() async {
    final query = _query.text.trim();
    if (query.isEmpty) {
      _toast('先输入搜索关键词');
      return;
    }
    final data = await _call(
      {'action': 'search', 'q': query},
      busyText: '搜索中…',
    );
    if (!mounted || data is! Map) {
      return;
    }
    final tracks = data['tracks'];
    final playlists = data['playlists'];
    setState(() {
      _results = [
        for (final item in (tracks is List ? tracks : const []))
          if (item is Map) Map<String, Object?>.from(item),
        for (final item in (playlists is List ? playlists : const []))
          if (item is Map)
            <String, Object?>{
              ...Map<String, Object?>.from(item),
              'context': item['uri'],
            },
      ];
    });
  }

  @override
  Widget build(BuildContext context) {
    return Dialog(
      backgroundColor: LunacColors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(10),
        side: BorderSide(color: LunacColors.border),
      ),
      child: SizedBox(
        width: 520,
        height: 520,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _buildHeader(),
            Divider(height: 1, color: LunacColors.divider),
            Expanded(
              child: SingleChildScrollView(
                padding: const EdgeInsets.fromLTRB(14, 10, 14, 12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    _buildAccount(),
                    const SizedBox(height: 10),
                    if (_state.connected) ...[
                      _buildNowPlaying(),
                      const SizedBox(height: 10),
                      _buildDevices(),
                      const SizedBox(height: 10),
                      _buildPlaylists(),
                      const SizedBox(height: 10),
                      _buildLibrary(),
                      const SizedBox(height: 10),
                      _buildSearch(),
                    ],
                    if (_message != null) ...[
                      const SizedBox(height: 10),
                      Text(
                        _message!,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10.5,
                          height: 1.45,
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildHeader() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 10, 8, 8),
      child: Row(
        children: [
          Text(
            'Spotify 在线库',
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 13,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(width: 8),
          Text(
            _state.connected
                ? '已连接${_state.displayName.isEmpty ? '' : '：${_state.displayName}'}'
                : '未连接',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
          const Spacer(),
          IconButton(
            tooltip: '关闭（Esc）',
            icon: const Icon(Icons.close, size: 16),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
            onPressed: () => Navigator.of(context).pop(),
          ),
        ],
      ),
    );
  }

  Widget _buildAccount() {
    final state = _state;
    if (state.error != null) {
      return Text(
        state.error!,
        style: TextStyle(color: LunacColors.danger, fontSize: 11),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          '账号授权走 PKCE（浏览器授权 → 本机环回回调），令牌落在 '
          '${state.path.isEmpty ? 'config/music.json' : state.path}。',
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 10,
            height: 1.45,
          ),
        ),
        const SizedBox(height: 6),
        if (state.stopActive) ...[
          Text(
            '${state.stopReason.isEmpty ? 'Spotify 限流' : state.stopReason}：'
            '等 ${state.retryAfterSecs} 秒',
            style: TextStyle(color: LunacColors.danger, fontSize: 10.5),
          ),
          const SizedBox(height: 4),
          Align(
            alignment: Alignment.centerLeft,
            child: _smallButton('立即恢复', _resumeApi),
          ),
          const SizedBox(height: 6),
        ],
        Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            if (!state.connected)
              _smallButton(
                state.pending ? '等待浏览器授权…' : '浏览器授权',
                _connect,
                primary: true,
              ),
            if (state.pending) _smallButton('刷新状态', _refreshState),
            if (state.connected) _smallButton('断开', _disconnect),
            if (!state.connected)
              Text(
                '回调：${state.redirectUri}',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 9.5),
              ),
          ],
        ),
        const SizedBox(height: 6),
        Text(
          state.builtin
              ? '当前使用内置 Client ID（不用填任何东西，直接点「浏览器授权」）。'
              : '当前使用自己的 Client ID：${state.clientId}',
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 9.5,
            height: 1.45,
          ),
        ),
        if (!state.connected) ...[
          const SizedBox(height: 2),
          Align(
            alignment: Alignment.centerLeft,
            child: LunacButton(
              label: _configOpen ? '收起 Client ID 设置' : '使用自己的 Client ID',
              tone: LunacButtonTone.ghost,
              compact: true,
              onPressed: () => setState(() => _configOpen = !_configOpen),
            ),
          ),
          if (_configOpen) ...[
            const SizedBox(height: 4),
            _configField(
              controller: _clientIdText,
              hint: 'Client ID（developer.spotify.com 创建应用后复制）',
            ),
            const SizedBox(height: 4),
            SizedBox(
              width: 120,
              child: _configField(controller: _portText, hint: '回调端口'),
            ),
            const SizedBox(height: 4),
            Row(
              children: [
                _smallButton('保存', _saveConfig, primary: true),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    'Redirect URI 要填：${state.redirectUri}',
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 9.5,
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 4),
            Text(
              '保存后更换 Client ID / 端口会清掉旧令牌，需要重新授权一次。',
              style: TextStyle(
                color: LunacColors.textMuted,
                fontSize: 9.5,
                height: 1.45,
              ),
            ),
          ],
        ],
      ],
    );
  }

  Widget _buildNowPlaying() {
    final now = _nowPlaying;
    final name = now?['name'];
    final artists = now?['artists'];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Text(
              '正在播放',
              style: TextStyle(color: LunacColors.text, fontSize: 11.5),
            ),
            const Spacer(),
            _smallButton('刷新', _loadNowPlaying),
          ],
        ),
        const SizedBox(height: 2),
        Text(
          name is String && name.isNotEmpty
              ? '$name${artists is String && artists.isNotEmpty ? ' · $artists' : ''}'
              : '（Spotify 没有在播放，或没有活动设备）',
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
        ),
        const SizedBox(height: 4),
        Row(
          children: [
            _smallButton('上一首', () => _control('previous')),
            const SizedBox(width: 6),
            _smallButton('播放 / 暂停', () => _control('play')),
            const SizedBox(width: 6),
            _smallButton('下一首', () => _control('next')),
          ],
        ),
        const SizedBox(height: 4),
        Row(
          children: [
            Text(
              '播放模式',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
            const SizedBox(width: 8),
            _smallButton('顺序', () => _setPlayMode('off')),
            const SizedBox(width: 6),
            _smallButton('随机', () => _setPlayMode('shuffle')),
            const SizedBox(width: 6),
            _smallButton('单曲循环', () => _setPlayMode('repeat_one')),
          ],
        ),
      ],
    );
  }

  Widget _buildDevices() {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Text(
              '设备',
              style: TextStyle(color: LunacColors.text, fontSize: 11.5),
            ),
            const Spacer(),
            _smallButton('自动就位', _autoconfigure),
            const SizedBox(width: 6),
            _smallButton('刷新设备', _loadDevices),
          ],
        ),
        if (_autoNote.isNotEmpty)
          Text(
            _autoNote,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
          ),
        if (_devices.isEmpty)
          Text(
            '没有设备：先在手机 / 桌面端打开一次 Spotify，再刷新。',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
          )
        else
          for (final device in _devices)
            InkWell(
              onTap: () {
                final id = device['id'];
                if (id is String && id.isNotEmpty) {
                  _transfer(id);
                }
              },
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 3),
                child: Row(
                  children: [
                    Icon(
                      device['active'] == true
                          ? Icons.play_circle
                          : Icons.circle_outlined,
                      size: 11,
                      color: device['active'] == true
                          ? LunacColors.accent
                          : LunacColors.textMuted,
                    ),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(
                        '${device['name'] ?? ''} · ${device['type'] ?? ''}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.textDim,
                          fontSize: 10.5,
                        ),
                      ),
                    ),
                    Text(
                      '接管',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 9.5,
                      ),
                    ),
                  ],
                ),
              ),
            ),
      ],
    );
  }

  Widget _buildPlaylists() {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Text(
              '我的歌单',
              style: TextStyle(color: LunacColors.text, fontSize: 11.5),
            ),
            const Spacer(),
            _smallButton('载入', _loadPlaylists),
          ],
        ),
        if (_playlists.isEmpty)
          Text(
            '还没有载入歌单',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
          )
        else
          for (final playlist in _playlists)
            InkWell(
              onTap: () => _playItem({'context': playlist['uri']}),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 3),
                child: Row(
                  children: [
                    Icon(
                      playlist['uri'] == _playingUri
                          ? Icons.graphic_eq
                          : Icons.queue_music,
                      size: 12,
                      color: playlist['uri'] == _playingUri
                          ? LunacColors.accent
                          : LunacColors.textMuted,
                    ),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(
                        '${playlist['name'] ?? ''}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.textDim,
                          fontSize: 10.5,
                        ),
                      ),
                    ),
                    Text(
                      '${playlist['tracks'] ?? 0} 首',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 9.5,
                      ),
                    ),
                  ],
                ),
              ),
            ),
      ],
    );
  }

  Widget _buildLibrary() {
    const kinds = <String, String>{
      'artists': '关注的歌手',
      'albums': '收藏的专辑',
      'shows': '收藏的播客',
      'top_artists': '常听歌手',
      'top_tracks': '常听歌曲',
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Text(
              '你的音乐库',
              style: TextStyle(color: LunacColors.text, fontSize: 11.5),
            ),
            const Spacer(),
            if (_libraryKind.isNotEmpty)
              _smallButton('刷新', () => _loadLibrary(_libraryKind)),
          ],
        ),
        const SizedBox(height: 2),
        Wrap(
          spacing: 6,
          runSpacing: 4,
          children: [
            for (final entry in kinds.entries)
              _smallButton(
                entry.value,
                () => _loadLibrary(entry.key),
                primary: _libraryKind == entry.key,
              ),
          ],
        ),
        if (_libraryKind.isNotEmpty) ...[
          const SizedBox(height: 4),
          Text(
            _libraryTitle,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
          ),
        ],
        for (final item in _library)
          InkWell(
            onTap: () => _openLibraryItem(item),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 3),
              child: Row(
                children: [
                  Icon(
                    switch (item['kind']) {
                      'artist' => Icons.person_outline,
                      'album' => Icons.album_outlined,
                      _ => Icons.podcasts_outlined,
                    },
                    size: 12,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      '${item['name'] ?? ''}'
                      '${item['subtitle'] is String && (item['subtitle'] as String).isNotEmpty ? ' · ${item['subtitle']}' : ''}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textDim,
                        fontSize: 10.5,
                      ),
                    ),
                  ),
                  if (item['total'] is int && (item['total'] as int) > 0)
                    Text(
                      '${item['total']}',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 9.5,
                      ),
                    ),
                ],
              ),
            ),
          ),
        for (final track in _libraryTracks)
          InkWell(
            onTap: () => _playItem(track),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 3),
              child: Row(
                children: [
                  Icon(
                    Icons.music_note,
                    size: 12,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      '${track['name'] ?? ''}'
                      '${track['artists'] is String && (track['artists'] as String).isNotEmpty ? ' · ${track['artists']}' : ''}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textDim,
                        fontSize: 10.5,
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        if (_libraryKind.isNotEmpty &&
            _library.isEmpty &&
            _libraryTracks.isEmpty)
          Text(
            '这一栏是空的；若 Spotify 返回 403，说明令牌缺对应权限'
            '（关注歌手要 user-follow-read，常听要 user-top-read）——重新授权一次即可。',
            style: TextStyle(
              color: LunacColors.textMuted,
              fontSize: 9.5,
              height: 1.45,
            ),
          ),
      ],
    );
  }

  Widget _buildSearch() {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _query,
                onSubmitted: (_) => _search(),
                style: TextStyle(color: LunacColors.text, fontSize: 11),
                decoration: lunacInputDecoration(
                  hintText: '搜索曲目 / 歌单',
                  contentPadding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 7,
                  ),
                ),
              ),
            ),
            const SizedBox(width: 8),
            _smallButton('搜索', _search, primary: true),
          ],
        ),
        if (_results.isNotEmpty) ...[
          const SizedBox(height: 4),
          for (final item in _results)
            InkWell(
              onTap: () => _playItem(item),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 3),
                child: Row(
                  children: [
                    Icon(
                      item['context'] != null
                          ? Icons.queue_music
                          : Icons.music_note,
                      size: 12,
                      color: LunacColors.textMuted,
                    ),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(
                        item['context'] != null
                            ? '${item['name'] ?? ''}（歌单）'
                            : '${item['name'] ?? ''}'
                                  '${item['artists'] is String && (item['artists'] as String).isNotEmpty ? ' · ${item['artists']}' : ''}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.textDim,
                          fontSize: 10.5,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
        ],
      ],
    );
  }

  /// 一个小的单行输入框（Client ID / 回调端口；样式与搜索框同一套）。
  Widget _configField({
    required TextEditingController controller,
    required String hint,
  }) {
    return TextField(
      controller: controller,
      style: TextStyle(color: LunacColors.text, fontSize: 11),
      decoration: lunacInputDecoration(
        hintText: hint,
        contentPadding: const EdgeInsets.symmetric(horizontal: 8, vertical: 7),
      ),
    );
  }

  Widget _smallButton(
    String label,
    VoidCallback onTap, {
    bool primary = false,
  }) {
    return LunacButton(
      label: label,
      tone: primary ? LunacButtonTone.primary : LunacButtonTone.secondary,
      compact: true,
      onPressed: _busy ? null : onTap,
    );
  }
}
