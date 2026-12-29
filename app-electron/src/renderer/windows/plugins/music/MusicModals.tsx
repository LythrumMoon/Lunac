/**
 * 音乐窗弹窗：目录选择、封面选择、添加方式与歌单编辑。
 */

import vinylCenterUrl from "../../../assets/music-vinyl-center.webp";
import { FilePickerModal } from "../../chat/FilePickerModal";
import { AddFolderModeModal } from "../AddFolderModeModal";
import { AddToPlaylistsModal } from "../AddToPlaylistsModal";
import { PlaylistEditorModal } from "../PlaylistEditorModal";
import { loadMusicPickerEntries, isCoverImage } from "./musicModel";
import type { MusicWindowModel } from "./musicViewModel";

export function MusicModals({ m }: { m: MusicWindowModel }) {
  const { queueList, folderPickerOpen, setFolderPickerOpen, coverPickerOpen, setCoverPickerOpen, selectedEditPaths, pendingAddFolder, setPendingAddFolder, addFolderModeOpen, setAddFolderModeOpen, addToPlaylistsOpen, setAddToPlaylistsOpen, editingPlaylist, setEditingPlaylist, editingAllLibrary, setEditingAllLibrary, editorFolderPickerOpen, setEditorFolderPickerOpen, library, playlists, applyAddFolderMode, confirmAddToPlaylists, pickMusicFolder, musicFolderPath, pickCoverImage, pickEditorFolder, savePlaylistDraft, onClose } = m;
  return (
    <>
      <FilePickerModal
        open={folderPickerOpen}
        title="添加歌曲"
        initialPath={musicFolderPath}
        loadEntries={loadMusicPickerEntries}
        directoryMode
        allowFolders
        hideChooseCurrentButton
        primaryActionLabel="添加"
        multiSelect={false}
        onClose={() => setFolderPickerOpen(false)}
        onAttach={(entries) => pickMusicFolder(entries[0])}
      />
      <FilePickerModal
        open={coverPickerOpen}
        title="选择歌单封面"
        initialPath={musicFolderPath}
        loadEntries={loadMusicPickerEntries}
        directoryMode={false}
        multiSelect={false}
        allowFolders={false}
        pickMode="file"
        onClose={() => setCoverPickerOpen(false)}
        onAttach={(entries) => pickCoverImage(entries.find(isCoverImage) ?? entries[0])}
      />
      <FilePickerModal
        open={editorFolderPickerOpen}
        title="选择歌曲目录"
        initialPath={editingPlaylist?.folder || musicFolderPath}
        loadEntries={loadMusicPickerEntries}
        directoryMode
        allowFolders
        hideChooseCurrentButton
        primaryActionLabel="添加"
        multiSelect={false}
        onClose={() => setEditorFolderPickerOpen(false)}
        onAttach={(entries) => pickEditorFolder(entries[0])}
      />
      <AddFolderModeModal
        open={addFolderModeOpen}
        folderPath={pendingAddFolder}
        onPick={applyAddFolderMode}
        onClose={() => {
          setAddFolderModeOpen(false);
          setPendingAddFolder("");
        }}
      />
      <AddToPlaylistsModal
        open={addToPlaylistsOpen}
        trackPaths={selectedEditPaths}
        playlists={queueList}
        defaultCover={vinylCenterUrl}
        onConfirm={confirmAddToPlaylists}
        onClose={() => setAddToPlaylistsOpen(false)}
      />
      <PlaylistEditorModal
        open={editingPlaylist !== null}
        playlist={editingPlaylist}
        allTracks={library}
        defaultCover={vinylCenterUrl}
        isAllLibrary={editingAllLibrary}
        onPickCover={() => setCoverPickerOpen(true)}
        onPickFolder={() => setEditorFolderPickerOpen(true)}
        onSave={savePlaylistDraft}
        onClose={() => {
          setEditingPlaylist(null);
          setEditingAllLibrary(false);
        }}
      />
    </>
  );
}
