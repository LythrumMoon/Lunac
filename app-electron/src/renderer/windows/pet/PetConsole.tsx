/**
 * Desktop Pet Console (EM-17): model transform debug, hotkeys, preset motions
 * and motion chains, proactive reactions, voice (GPT-SoVITS) and the pet
 * persona cards (Pet V4: 独立人格库 + `PetPersonaEditorModal` 弹窗).
 *
 * 阶段 1 · 域 A · 切片 A1b：本文件只保留主壳（顶栏 / 页签按钮 / 通知 / 弹窗），
 * 各页签与共享契约在 `./console/` 下；原先公开的类型 / 常量 / 函数在此原样重导出。
 */

import "../../styles/pet.css";

import { FloatingDownloadCenter } from "../../components/FloatingDownloadCenter";
import { WindowHeader } from "../../components/WindowHeader";
import { FilePickerModal } from "../chat/FilePickerModal";
import { PetPersonaEditorModal } from "./PetPersonaEditorModal";
import { PetTouchZonePane } from "./PetTouchZonePane";
import { PetUiSkinPane } from "./PetUiSkinPane";
import { PetDebugTab } from "./console/PetDebugTab";
import { PetHotkeyTab } from "./console/PetHotkeyTab";
import { PetMotionTab } from "./console/PetMotionTab";
import { PetProactiveTab } from "./console/PetProactiveTab";
import { PetVoiceTab } from "./console/PetVoiceTab";
import { PetPersonaHubTab } from "./console/PetPersonaHubTab";
import { PetAccessoryTab } from "./console/PetAccessoryTab";
import { PetPersonaTabBadge } from "./console/PetMemoryEvolutionTree";
import { TopTransformPanel } from "./console/ui";
import { usePetConsoleCtx } from "./console/usePetConsoleCtx";
import { PET_CONSOLE_TABS, loadPetPickerEntries } from "./console/types";
import type { PetConsoleProps } from "./console/types";

export * from "./console/types";

export function PetConsole(props: PetConsoleProps) {
  const ctx = usePetConsoleCtx(props);
  const { pinned = false, onTogglePin, onMinimize, onClose } = props;
  const {
    tab, setTab, localConfig, personaId, setDaemonPersonas, personaEditor, setPersonaEditor,
    picker, setPicker, lastDir, notice, noticeError, flash, updateConfig, openPicker,
    applyPicked, commitPersona, mergedPersonas, reloadPetPersonas, voiceZipvoice, engineCard,
  } = ctx;

  return (
    <section className="lunac-pet-console" aria-label="桌宠控制台">
      <WindowHeader
        title="桌宠控制台"
        pinned={pinned}
        onTogglePin={onTogglePin}
        onMinimize={onMinimize}
        onClose={onClose}
      />
      <div className="lunac-pet-download-bar">
        <FloatingDownloadCenter variant="inline" />
      </div>
      <TopTransformPanel
        config={localConfig}
        onChange={updateConfig}
        onImport={() => openPicker("model")}
      />
      {engineCard}
      <nav className="lunac-pet-tabs" aria-label="桌宠控制台分类">
        {PET_CONSOLE_TABS.map((item) => (
          <button
            key={item.id}
            type="button"
            className="lunac-pet-tabs__item"
            role="tab"
            data-active={tab === item.id ? "true" : "false"}
            aria-selected={tab === item.id ? "true" : "false"}
            aria-current={tab === item.id ? "page" : undefined}
            onClick={() => setTab(item.id)}
          >
            {item.label}
            {item.id === "persona" ? <PetPersonaTabBadge personaId={personaId} /> : null}
          </button>
        ))}
      </nav>
      <div className="lunac-pet-content" data-tab={tab} role="tabpanel">
        {tab === "debug" ? <PetDebugTab ctx={ctx} /> : null}
        {tab === "hotkey" ? <PetHotkeyTab ctx={ctx} /> : null}
        {tab === "motion" ? <PetMotionTab ctx={ctx} /> : null}
        {tab === "proactive" ? <PetProactiveTab ctx={ctx} /> : null}
        {tab === "voice" ? <PetVoiceTab ctx={ctx} /> : null}
        {tab === "persona" ? <PetPersonaHubTab ctx={ctx} /> : null}
        {tab === "touch" ? <PetTouchZonePane onNotice={flash} /> : null}
        {tab === "ui" ? <PetUiSkinPane onNotice={flash} /> : null}
        {tab === "accessory" ? <PetAccessoryTab onNotice={flash} /> : null}
      </div>
      {notice ? (
        <div className="lunac-pet-notice" role="status" data-error={noticeError ? "true" : "false"}>
          {notice}
        </div>
      ) : null}
      <PetPersonaEditorModal
        open={personaEditor !== null}
        persona={personaEditor?.persona ?? null}
        onClose={() => setPersonaEditor(null)}
        onSaved={(saved) => {
          flash(`已保存桌宠人格「${saved.name}」`);
          reloadPetPersonas();
        }}
        onDeleted={(id) => {
          const remaining = mergedPersonas.filter((item) => item.id !== id);
          setDaemonPersonas(remaining);
          flash("已删除桌宠人格");
          if (personaId === id) {
            commitPersona(remaining[0]?.id ?? "");
          }
        }}
      />
      <FilePickerModal
        open={picker !== null}
        title={
          picker === "voice"
            ? "选择参考音频"
            : picker === "voice-zip"
              ? voiceZipvoice
                ? "选择本地 ZipVoice 语音包 (.zip / .tar.bz2)"
                : "选择本地 GPT-SoVITS 压缩包 (.zip)"
              : picker === "image"
                ? "选择图片形象"
                : "选择 Live2D 模型"
        }
        initialPath={lastDir}
        loadEntries={loadPetPickerEntries}
        directoryMode={false}
        multiSelect={false}
        // A Live2D model may be picked either as a model folder or as the
        // `.model3.json` inside it; the daemon resolves the folder for us.
        allowFolders={picker === "model"}
        pickMode="file"
        onClose={() => setPicker(null)}
        onAttach={(entries) => applyPicked(entries[0]?.path ?? "")}
      />
    </section>
  );
}
