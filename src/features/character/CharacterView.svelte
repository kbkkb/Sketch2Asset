<script lang="ts">
  import { onMount, onDestroy } from 'svelte';
  import { listen, type UnlistenFn } from '@tauri-apps/api/event';
  import {
    Users,
    Shirt,
    Film,
    Smile,
    Sparkles,
    Play,
    Pause,
    Square,
    SkipBack,
    SkipForward,
    Upload,
    Download,
    Save,
    Loader2,
    RefreshCw,
    Sliders,
    FolderOpen,
    X,
    Columns3,
    Wand2,
    ShieldCheck,
    PlusCircle,
    ZoomIn,
    ZoomOut,
    RotateCcw,
    Move3d,
    Move,
    Hand,
    Maximize2,
    Trash2,
    Eye,
    Check,
    Layers
  } from '@lucide/svelte';
  import { api, assetUrl } from '$lib/api';
  import type { AssetItem, PoseActionClip } from '$lib/api/types';
  import { appStore } from '$lib/stores/settings.svelte';
  import { i18n } from '$lib/i18n/index.svelte';
  import { loadPersistedState, savePersistedState } from '$lib/stores/workspace';
  import ProviderModelPicker from '$lib/components/ui/ProviderModelPicker.svelte';
  import { STYLE_PRESETS } from '$features/generate/presets';
  import {
    CHARACTER_MODULES,
    EXPRESSION_PRESETS,
    buildSafeGridGuideDataUrl,
    type CharacterModuleId
  } from './modules';
  import Pose3DStudio from './Pose3DStudio.svelte';
  import {
    BUILTIN_POSE_CLIPS,
    CAMERA_PRESETS,
    cloneClip,
    renderClipToSpriteSheetDataUrl
  } from './pose3dEngine';
  import {
    detectTurnaroundSplits,
    sliceTurnaroundViews,
    sliceAndAlignSpriteSheet,
    composeAlignedSpriteSheet,
    type TurnaroundSliceItem,
    type SpriteFrameItem,
    type FrameTweak
  } from '$lib/imaging/spritesheet';

  // ============================================================================
  // Modular Hub Navigation State (Extensible Registry Architecture)
  // ============================================================================
  let activeModule = $state<CharacterModuleId>('spritesheet');
  let isGenerating = $state(false);
  let selectedStyle = $state('anime');
  let charDraftHydrated = $state(false);

  // Shared Filmstrip Gallery (Read-only asset picker; each module has its OWN independent slots!)
  let charProjectFilter = $state<string>('_all');
  let galleryAssets = $state<AssetItem[]>([]);
  let previewLightbox = $state<{
    title: string;
    dataUrl: string;
    width?: number;
    height?: number;
  } | null>(null);
  let charContextMenu = $state<{ x: number; y: number; asset: AssetItem } | null>(null);

  // ============================================================================
  // MODULE 1: Turnaround & Skinning Studio (三视图与角色换肤 — 独立状态)
  // ============================================================================
  let designTab = $state<'turnaround' | 'skin'>('turnaround');
  let designAnchorDataUrl = $state<string>('');
  let designAnchorLabel = $state<string>('');
  let designAnchorAssetId = $state<string>('');
  let turnaroundAssetId = $state<string>('');
  let designAnchorInputEl = $state<HTMLInputElement | null>(null);

  // Sub-panel 1A: Turnaround Sheet (Clean prompt with virtual placeholder)
  let turnaroundLayout = $state<'3view_horiz' | 'single_portrait'>('3view_horiz');
  let turnaroundPrompt = $state('');
  let activeTurnaroundTags = $state<string[]>(['apose', 'consistent_ratio', 'clean_layer']);
  let turnaroundCanvas: HTMLCanvasElement | null = null;
  let turnaroundDataUrl = $state<string>('');
  let turnaroundWidth = $state(0);
  let turnaroundHeight = $state(0);
  let split1 = $state(0.3333);
  let split2 = $state(0.6667);
  let showSplitGuides = $state(true);
  let autoCutoutSlices = $state(true);
  let slicedViews = $state<TurnaroundSliceItem[]>([]);
  let isSavingSlices = $state(false);

  const TURNAROUND_MODIFIERS = [
    {
      id: 'apose',
      label: '标准 A-Pose 站姿',
      labelEn: 'Standard A-Pose',
      snippet: 'symmetrical A-pose standing posture, arms slightly angled at 30 degrees, clear limb separation'
    },
    {
      id: 'tpose',
      label: '绑定 T-Pose 站姿',
      labelEn: 'Rigging T-Pose',
      snippet: 'strictly horizontal T-pose arms for 3D/2D rigging reference'
    },
    {
      id: 'consistent_ratio',
      label: '严格对齐头身比基线',
      labelEn: 'Aligned Head/Foot Baselines',
      snippet: 'strictly aligned head-top and foot-bottom horizontal reference baselines across all views'
    },
    {
      id: 'chibi',
      label: 'Q版二头身比例 (Chibi)',
      labelEn: '2-Head Chibi Ratio',
      snippet: '2-head-tall cute chibi game character proportion, expressive oversized head'
    },
    {
      id: 'clean_layer',
      label: '分层服饰结构清晰',
      labelEn: 'Clean Layered Costume',
      snippet: 'clear costume material separation, distinct armor, cloth, belt, and accessory silhouettes'
    },
    {
      id: 'pixel_strict',
      label: '严格等大像素格 (Pixel)',
      labelEn: 'Strict 1:1 Pixel Grid',
      snippet: 'strictly uniform 1:1 square pixel grid, zero mixels, crisp 1px dark outline'
    }
  ];

  // Sub-panel 1B: Skin / Outfit Variant (Clean prompt with virtual placeholder)
  let skinPrompt = $state('');
  let skinLockMode = $state<'keep_layout' | 'new_turnaround' | 'new_portrait'>('keep_layout');
  let skinExtraOutfitRefDataUrl = $state<string>('');
  let skinResultDataUrl = $state<string>('');
  let skinResultAsset = $state<AssetItem | null>(null);
  let skinCompareSideBySide = $state(true);

  const SKIN_PRESET_THEMES = [
    {
      label: '新手冒险者皮甲',
      labelEn: 'Adventurer Leather Armor',
      text: '轻便的棕色皮甲与麻布披风、腰挂小型生命药水与旅行包',
      textEn: 'Light brown leather armor with linen cloak, belt-hung health potion and travel pouch'
    },
    {
      label: '皇家圣骑士金甲',
      labelEn: 'Royal Paladin Gold Armor',
      text: '华丽的纯白与暗金雕花圣骑士全身重甲、蓝宝石肩甲与神圣披风',
      textEn: 'Ornate white and dark-gold engraved paladin full plate armor, sapphire pauldrons and holy cape'
    },
    {
      label: '暗影刺客夜行衣',
      labelEn: 'Shadow Assassin Attire',
      text: '修身的玄黑潜行皮衣、暗紫发光符文护腕、兜帽与双匕首挂饰',
      textEn: 'Sleek obsidian stealth leather suit, glowing purple rune bracers, hood and dual daggers'
    },
    {
      label: '赛博霓虹机能服',
      labelEn: 'Cyberpunk Techwear',
      text: '赛博朋克高科技战术机能风衣、青色霓虹导光条、半透明战术护目镜',
      textEn: 'High-tech cyberpunk tactical trench coat, cyan neon light strips, translucent tactical visor'
    },
    {
      label: '东方仙侠流云袍',
      labelEn: 'Xianxia Cloud Robe',
      text: '飘逸的青白渐变仙侠广袖长袍、金色云纹刺绣、腰间玉佩流苏',
      textEn: 'Flowing cyan-white gradient immortal wide-sleeve robe, gold cloud embroidery, jade pendant tassel'
    },
    {
      label: '重装机甲外骨骼',
      labelEn: 'Heavy Mecha Exoskeleton',
      text: '硬核科幻动力外骨骼装甲、蜂巢能量核心护胸、机械关节护腿',
      textEn: 'Hardcore sci-fi powered exoskeleton armor, honeycomb energy core chestplate, mechanical greaves'
    }
  ];

  // ============================================================================
  // MODULE 2: Sprite Sheet & Pivot Animation Studio (序列帧动画工坊 — 完全独立状态!)
  // ============================================================================
  // Slot A: 序列帧生图专用的「角色外观参考图」
  let spriteCharRefDataUrl = $state<string>('');
  let spriteCharRefLabel = $state<string>('');
  let spriteCharRefAssetId = $state<string>('');
  let spriteCharRefInputEl = $state<HTMLInputElement | null>(null);
  let showCharRefPicker = $state(false);

  // Slot A2: 序列帧生图专用的「3D 动作姿态参考图」
  let allPoseClips = $state<PoseActionClip[]>(BUILTIN_POSE_CLIPS.map(cloneClip));
  let spritePoseRefDataUrl = $state<string>('');
  let spritePoseRefLabel = $state<string>('');
  let spritePoseRefIsManual = $state(false);
  let showPoseRefPicker = $state(false);
  let quickPoseActionId = $state<string>('none');
  let quickPoseCameraId = $state<string>('follow_clip');
  let autoCapture3DPose = $state(true);
  let externalMcpClip = $state<PoseActionClip | null>(null);
  let mcpPollTimer: ReturnType<typeof setInterval> | null = null;
  let unlistenMcp: UnlistenFn | null = null;
  let mcpCharTimer: ReturnType<typeof setInterval> | null = null;
  let mcpCharTask = $state<{
    taskId: string;
    subMode: string;
    prompt: string;
    elapsedSec: number;
  } | null>(null);

  // Slot B: 待切帧与动画预览的「序列帧网格大图」
  let spriteSheetCanvas: HTMLCanvasElement | null = null;
  let spriteSheetDataUrl = $state<string>('');
  let spriteSheetAssetId = $state<string>('');
  let sheetFileInputEl = $state<HTMLInputElement | null>(null);

  let gridPreset = $state('2x4');
  let sheetRows = $state(2);
  let sheetCols = $state(4);
  let spriteExtraPrompt = $state('');
  let injectSafeGridGuide = $state(true);
  let spritePixelGridPerFrame = $state<0 | 32 | 48 | 64>(48);
  let spritePixelGridStyle = $state<'chroma' | 'neutral'>('chroma');
  let spritePixelAutoCutout = $state(true);
  let spritePreSnappedByGuide = $state(false);

  // Anti-Out-of-Bounds Slicing & Pivot Alignment Options
  let spriteRemoveBg = $state(true);
  let spriteSmartIsland = $state(true);
  let spritePreventClip = $state(true);
  let spriteAlignPivot = $state(true);
  let spritePreserveArc = $state(false);
  let spritePixelClean = $state(false);
  let spriteBaselineRatio = $state(0.86);
  let frameTweaks = $state<FrameTweak[]>([]);
  let spriteFrames = $state<SpriteFrameItem[]>([]);

  // Animation Player + Wheel Zoom & Drag Pan state
  let isPlaying = $state(true);
  let fps = $state(8);
  let pingPongLoop = $state(false);
  let onionSkin = $state(false);
  let showPivotGuide = $state(true);
  let previewBackdrop = $state<'checker' | 'dark' | 'light'>('checker');
  let currentFrameIdx = $state(0);
  let animDirection = 1;
  let animTimer: ReturnType<typeof setInterval> | null = null;

  let previewZoom = $state(1);
  let previewPanX = $state(0);
  let previewPanY = $state(0);
  let previewDragMode = $state<'pan' | 'frame'>('pan');
  let previewDragging = $state(false);
  let previewDraggingFrame = $state(false);
  let previewDragStart = { x: 0, y: 0, px: 0, py: 0, frameIdx: -1, origDx: 0, origDy: 0 };

  // ============================================================================
  // MODULE 3: Expression Sheet Studio (角色表情差分集 — 独立状态)
  // ============================================================================
  let exprCharRefDataUrl = $state<string>('');
  let exprCharRefLabel = $state<string>('');
  let exprCharRefAssetId = $state<string>('');
  let exprCharRefInputEl = $state<HTMLInputElement | null>(null);
  let showExprRefPicker = $state(false);
  let exprGenMode = $state<'portraits' | 'grid'>('portraits');
  let selectedExprIds = $state<string[]>(['smile', 'angry', 'sad', 'surprised']);
  let exprPortraitSize = $state<'auto' | '1024x1536' | '1024x1024' | '1536x1024'>('auto');
  let exprPortraitResults = $state<
    { id: string; label: string; dataUrl: string; asset?: AssetItem }[]
  >([]);
  let exprProgressText = $state('');
  let exprGrid = $state<'2x2' | '2x3'>('2x3');
  let exprPrompt = $state('');
  let exprSheetCanvas: HTMLCanvasElement | null = null;
  let exprSheetDataUrl = $state<string>('');
  let exprSheetAssetId = $state<string>('');
  let exprFrames = $state<SpriteFrameItem[]>([]);

  let enabledFrames = $derived(
    spriteFrames.filter((_, idx) => frameTweaks[idx]?.enabled ?? true)
  );
  let activeDisplayFrame = $derived(
    enabledFrames[currentFrameIdx % Math.max(1, enabledFrames.length)] ?? spriteFrames[0] ?? null
  );
  let prevOnionFrame = $derived(
    enabledFrames.length > 1
      ? enabledFrames[(currentFrameIdx - 1 + enabledFrames.length) % enabledFrames.length] ?? null
      : null
  );

  function getStylePrompt(): string {
    const s = STYLE_PRESETS.find((x) => x.id === selectedStyle);
    return s?.promptSuffix ?? '';
  }

  function handlePreviewWheel(e: WheelEvent) {
    e.preventDefault();
    const factor = e.deltaY < 0 ? 1.18 : 1 / 1.18;
    const nextZoom = Math.min(8, Math.max(0.4, Number((previewZoom * factor).toFixed(2))));
    previewZoom = nextZoom;
  }

  function handlePreviewPointerDown(e: PointerEvent) {
    if (e.button !== 0 && e.button !== 1) return;
    const isFrameDrag = (previewDragMode === 'frame' || e.altKey) && e.button === 0 && !!activeDisplayFrame;
    previewDragging = true;
    previewDraggingFrame = isFrameDrag;
    const activeIdx = activeDisplayFrame?.index ?? -1;
    const curTw = activeIdx >= 0 ? frameTweaks[activeIdx] : undefined;
    if (isFrameDrag) {
      isPlaying = false;
    }
    previewDragStart = {
      x: e.clientX,
      y: e.clientY,
      px: previewPanX,
      py: previewPanY,
      frameIdx: activeIdx,
      origDx: curTw?.dx ?? 0,
      origDy: curTw?.dy ?? 0
    };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function handlePreviewPointerMove(e: PointerEvent) {
    if (!previewDragging) return;
    if (previewDraggingFrame && previewDragStart.frameIdx >= 0) {
      const scale = Math.max(0.25, previewZoom);
      const deltaX = Math.round((e.clientX - previewDragStart.x) / scale);
      const deltaY = Math.round((e.clientY - previewDragStart.y) / scale);
      const targetIdx = previewDragStart.frameIdx;
      frameTweaks = frameTweaks.map((t, i) =>
        i === targetIdx
          ? {
              ...t,
              dx: previewDragStart.origDx + deltaX,
              dy: previewDragStart.origDy + deltaY
            }
          : t
      );
      rebuildSpriteFrames();
    } else {
      previewPanX = previewDragStart.px + (e.clientX - previewDragStart.x);
      previewPanY = previewDragStart.py + (e.clientY - previewDragStart.y);
    }
  }

  function handlePreviewPointerUp() {
    previewDragging = false;
    previewDraggingFrame = false;
  }

  function handleWindowKeyDown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      if (previewLightbox) {
        e.preventDefault();
        previewLightbox = null;
        return;
      }
      if (charContextMenu) {
        e.preventDefault();
        charContextMenu = null;
        return;
      }
    }
    if (appStore.activeView !== 'character' || activeModule !== 'spritesheet') return;
    if (!activeDisplayFrame) return;
    const el = document.activeElement;
    if (
      el &&
      (el.tagName === 'INPUT' ||
        el.tagName === 'TEXTAREA' ||
        el.tagName === 'SELECT' ||
        (el as HTMLElement).isContentEditable)
    ) {
      return;
    }
    const step = e.shiftKey ? 5 : 1;
    if (e.key === 'ArrowLeft') {
      e.preventDefault();
      isPlaying = false;
      nudgeCurrentFrame(-step, 0);
    } else if (e.key === 'ArrowRight') {
      e.preventDefault();
      isPlaying = false;
      nudgeCurrentFrame(step, 0);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      isPlaying = false;
      nudgeCurrentFrame(0, -step);
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      isPlaying = false;
      nudgeCurrentFrame(0, step);
    }
  }

  async function loadPoseClips() {
    try {
      const remote = await api.listPoseActions();
      if (Array.isArray(remote) && remote.length > 0) {
        const merged = remote.map((c) => cloneClip(c));
        for (const b of BUILTIN_POSE_CLIPS) {
          if (!merged.some((m) => m.id === b.id)) {
            merged.push(cloneClip(b));
          }
        }
        allPoseClips = merged;
        if (quickPoseActionId !== 'none' && !merged.some((c) => c.id === quickPoseActionId)) {
          quickPoseActionId = 'none';
        }
        return;
      }
    } catch {
      // Fallback to built-in clips when backend list is unavailable
    }
    allPoseClips = BUILTIN_POSE_CLIPS.map(cloneClip);
  }

  function build3DPoseRefForClip(
    actionId: string,
    cameraId: string,
    rows: number,
    cols: number,
    targetW?: number,
    targetH?: number
  ): { dataUrl: string; label: string; clip: PoseActionClip } | null {
    if (!actionId || actionId === 'none') return null;
    const baseClip =
      allPoseClips.find((c) => c.id === actionId) ??
      BUILTIN_POSE_CLIPS.find((c) => c.id === actionId);
    if (!baseClip) return null;
    const clip = cloneClip(baseClip);
    let camLabel = '';
    if (cameraId !== 'follow_clip') {
      const camPreset = CAMERA_PRESETS.find((c) => c.id === cameraId);
      if (camPreset) {
        clip.camera = {
          preset: camPreset.id,
          yaw: camPreset.yaw,
          pitch: camPreset.pitch,
          ortho: camPreset.ortho,
          zoom: camPreset.zoom
        };
        camLabel = i18n.locale === 'en' ? camPreset.labelEn : camPreset.label;
      }
    } else {
      const matchedCam = CAMERA_PRESETS.find((c) => c.id === clip.camera?.preset);
      camLabel = matchedCam
        ? i18n.locale === 'en'
          ? matchedCam.labelEn
          : matchedCam.label
        : i18n.locale === 'en'
          ? 'Action Cam'
          : '动作视角';
    }
    const w = targetW ?? (cols > rows ? 1536 : 1024);
    const h = targetH ?? 1024;
    const durl = renderClipToSpriteSheetDataUrl(clip, rows, cols, w, h);
    const clipName = i18n.locale === 'en' ? clip.nameEn || clip.name : clip.name;
    return {
      dataUrl: durl,
      label: `3D: ${clipName} (${camLabel})`,
      clip
    };
  }

  function generateQuick3DPoseRef() {
    const built = build3DPoseRefForClip(quickPoseActionId, quickPoseCameraId, sheetRows, sheetCols);
    if (!built) {
      appStore.toast(
        'info',
        i18n.locale === 'en'
          ? 'Please select a 3D action template first'
          : '请先在下拉框选择一个具体的 3D 动作模板'
      );
      return;
    }
    spritePoseRefDataUrl = built.dataUrl;
    spritePoseRefLabel = built.label;
    spritePoseRefIsManual = false;
    appStore.toast(
      'ok',
      i18n.locale === 'en'
        ? `Generated ${sheetRows}×${sheetCols} 3D stickman pose sheet`
        : `已生成 ${sheetRows}×${sheetCols} 无光照 3D 火柴人动作参考图`
    );
  }

  function resetPreviewTransform() {
    previewZoom = 1;
    previewPanX = 0;
    previewPanY = 0;
  }

  onMount(async () => {
    const saved = loadPersistedState('character', {
      activeModule: 'spritesheet' as CharacterModuleId,
      designTab: 'turnaround' as 'turnaround' | 'skin',
      selectedStyle: 'anime',
      designAnchorAssetId: '',
      turnaroundLayout: '3view_horiz' as '3view_horiz' | 'single_portrait',
      turnaroundPrompt: '',
      activeTurnaroundTags: ['apose', 'consistent_ratio', 'clean_layer'] as string[],
      split1: 0.3333,
      split2: 0.6667,
      showSplitGuides: true,
      autoCutoutSlices: true,
      skinPrompt: '',
      skinLockMode: 'keep_layout' as 'keep_layout' | 'new_turnaround' | 'new_portrait',
      skinCompareSideBySide: true,
      spriteCharRefAssetId: '',
      spriteSheetAssetId: '',
      quickPoseActionId: 'none',
      quickPoseCameraId: 'follow_clip',
      autoCapture3DPose: true,
      gridPreset: '2x4',
      sheetRows: 2,
      sheetCols: 4,
      spriteExtraPrompt: '',
      injectSafeGridGuide: true,
      spritePixelGridPerFrame: 48 as 0 | 32 | 48 | 64,
      spritePixelGridStyle: 'chroma' as 'chroma' | 'neutral',
      spritePixelAutoCutout: true,
      spriteRemoveBg: true,
      spriteSmartIsland: true,
      spritePreventClip: true,
      spriteAlignPivot: true,
      spritePixelClean: false,
      spriteBaselineRatio: 0.86,
      fps: 8,
      pingPongLoop: false,
      onionSkin: false,
      showPivotGuide: true,
      previewBackdrop: 'checker' as 'checker' | 'dark' | 'light',
      exprCharRefAssetId: '',
      exprGenMode: 'portraits' as 'portraits' | 'grid',
      selectedExprIds: ['smile', 'angry', 'sad', 'surprised'] as string[],
      exprPortraitSize: 'auto' as 'auto' | '1024x1536' | '1024x1024' | '1536x1024',
      exprGrid: '2x3' as '2x2' | '2x3',
      exprPrompt: ''
    });

    activeModule = saved.activeModule || 'spritesheet';
    designTab = saved.designTab || 'turnaround';
    selectedStyle = saved.selectedStyle || 'anime';
    turnaroundLayout = saved.turnaroundLayout || '3view_horiz';
    turnaroundPrompt = saved.turnaroundPrompt || '';
    activeTurnaroundTags = Array.isArray(saved.activeTurnaroundTags)
      ? saved.activeTurnaroundTags
      : ['apose', 'consistent_ratio', 'clean_layer'];
    split1 = saved.split1 ?? 0.3333;
    split2 = saved.split2 ?? 0.6667;
    showSplitGuides = saved.showSplitGuides ?? true;
    autoCutoutSlices = saved.autoCutoutSlices ?? true;
    skinPrompt = saved.skinPrompt || '';
    skinLockMode = saved.skinLockMode || 'keep_layout';
    skinCompareSideBySide = saved.skinCompareSideBySide ?? true;

    quickPoseActionId = saved.quickPoseActionId || 'none';
    quickPoseCameraId = saved.quickPoseCameraId || 'follow_clip';
    autoCapture3DPose = saved.autoCapture3DPose ?? true;
    gridPreset = saved.gridPreset || '2x4';
    sheetRows = saved.sheetRows ?? 2;
    sheetCols = saved.sheetCols ?? 4;
    spriteExtraPrompt = saved.spriteExtraPrompt || '';
    injectSafeGridGuide = saved.injectSafeGridGuide ?? true;
    spritePixelGridPerFrame = ([0, 32, 48, 64].includes(saved.spritePixelGridPerFrame)
      ? saved.spritePixelGridPerFrame
      : 48) as 0 | 32 | 48 | 64;
    spritePixelGridStyle = saved.spritePixelGridStyle === 'neutral' ? 'neutral' : 'chroma';
    spritePixelAutoCutout = saved.spritePixelAutoCutout ?? true;
    spriteRemoveBg = saved.spriteRemoveBg ?? true;
    spriteSmartIsland = saved.spriteSmartIsland ?? true;
    spritePreventClip = saved.spritePreventClip ?? true;
    spriteAlignPivot = saved.spriteAlignPivot ?? true;
    spritePixelClean = saved.spritePixelClean ?? false;
    spriteBaselineRatio = saved.spriteBaselineRatio ?? 0.86;
    fps = saved.fps ?? 8;
    pingPongLoop = saved.pingPongLoop ?? false;
    onionSkin = saved.onionSkin ?? false;
    showPivotGuide = saved.showPivotGuide ?? true;
    previewBackdrop = saved.previewBackdrop || 'checker';
    exprGenMode = saved.exprGenMode === 'grid' ? 'grid' : 'portraits';
    selectedExprIds = Array.isArray(saved.selectedExprIds)
      ? saved.selectedExprIds
      : ['smile', 'angry', 'sad', 'surprised'];
    exprPortraitSize = saved.exprPortraitSize || 'auto';
    exprGrid = saved.exprGrid || '2x3';
    exprPrompt = saved.exprPrompt || '';

    if (appStore.settings?.activeProject) {
      charProjectFilter = appStore.settings.activeProject;
    }
    await Promise.all([refreshGallery(), loadPoseClips()]);

    if (appStore.characterPendingAsset) {
      const pending = appStore.characterPendingAsset;
      appStore.characterPendingAsset = null;
      await routeAssetFromExternal(pending, appStore.characterSubMode);
    } else if (galleryAssets.length > 0) {
      const designItem = saved.designAnchorAssetId
        ? galleryAssets.find((a) => a.id === saved.designAnchorAssetId)
        : null;
      if (designItem) {
        await setDesignAnchorFromAsset(designItem, false);
      }

      const spriteRefItem = saved.spriteCharRefAssetId
        ? galleryAssets.find((a) => a.id === saved.spriteCharRefAssetId)
        : null;
      if (spriteRefItem) {
        await setSpriteCharRefFromAsset(spriteRefItem, false);
      }

      const sheetItem = saved.spriteSheetAssetId
        ? galleryAssets.find((a) => a.id === saved.spriteSheetAssetId)
        : galleryAssets.find((a) => a.archetype === 'sprite_sheet') ?? galleryAssets[0] ?? null;
      if (sheetItem) {
        await loadSpriteSheetAsset(sheetItem, false);
      }

      const exprRefItem = saved.exprCharRefAssetId
        ? galleryAssets.find((a) => a.id === saved.exprCharRefAssetId)
        : null;
      if (exprRefItem) {
        await setExprCharRefFromAsset(exprRefItem, false);
      }
    }

    charDraftHydrated = true;
    restartAnimTimer();

    window.addEventListener('keydown', handleWindowKeyDown);

    let isHandlingMcpPose = false;
    async function processPendingMcpPoseRequest() {
      if (isHandlingMcpPose) return;
      isHandlingMcpPose = true;
      try {
        const req = await api.pollMcpPoseRequest();
        if (req && req.reqId && req.action) {
          externalMcpClip = cloneClip(req.action);
          const r = req.rows || req.action.defaultRows || 2;
          const c = req.cols || req.action.defaultCols || 3;
          const w = req.width || (c > r ? 1536 : 1024);
          const h = req.height || 1024;
          const durl = renderClipToSpriteSheetDataUrl(req.action, r, c, w, h);
          spritePoseRefDataUrl = durl;
          spritePoseRefLabel = `MCP 3D: ${req.action.name}`;
          await api.completeMcpPoseRequest(req.reqId, durl);
        }
      } catch {
        // ignore polling error when backend is idle
      } finally {
        isHandlingMcpPose = false;
      }
    }

    unlistenMcp = await listen<any>('mcp-ui-event', async (ev) => {
      const p = ev.payload ?? {};
      if (p.kind === 'pose_render_requested') {
        await processPendingMcpPoseRequest();
        return;
      }
      if (p.kind === 'character_started') {
        const sub = p.subMode || 'spritesheet';
        if (sub === 'spritesheet') {
          activeModule = 'spritesheet';
          if (p.prompt) spriteExtraPrompt = p.prompt;
        } else if (sub === 'expression') {
          activeModule = 'expression';
          if (p.prompt) exprPrompt = p.prompt;
        } else {
          activeModule = 'turnaround_skin';
          designTab = sub === 'outfit' ? 'skin' : 'turnaround';
          if (p.prompt) {
            if (sub === 'outfit') skinPrompt = p.prompt;
            else turnaroundPrompt = p.prompt;
          }
        }
        isGenerating = true;
        if (mcpCharTimer) clearInterval(mcpCharTimer);
        const tStart = Date.now();
        mcpCharTask = {
          taskId: p.taskId,
          subMode: sub,
          prompt: p.prompt || '',
          elapsedSec: 0
        };
        mcpCharTimer = setInterval(() => {
          if (mcpCharTask) {
            mcpCharTask = {
              ...mcpCharTask,
              elapsedSec: Math.floor((Date.now() - tStart) / 1000)
            };
          }
        }, 500);
      } else if (p.kind === 'character_completed') {
        if (mcpCharTimer) {
          clearInterval(mcpCharTimer);
          mcpCharTimer = null;
        }
        isGenerating = false;
        mcpCharTask = null;
        await refreshGallery();
        if (p.asset?.filePath) {
          const sub = p.subMode || 'spritesheet';
          try {
            if (sub === 'spritesheet') {
              await loadSpriteSheetAsset(p.asset, true);
            } else if (sub === 'turnaround') {
              const durl = await api.readImageDataUrl(p.asset.filePath);
              turnaroundAssetId = p.asset.id;
              await loadTurnaroundFromDataUrl(durl);
            } else if (sub === 'outfit') {
              const durl = await api.readImageDataUrl(p.asset.filePath);
              skinResultAsset = p.asset;
              skinResultDataUrl = durl;
            } else if (sub === 'expression') {
              const durl = await api.readImageDataUrl(p.asset.filePath);
              exprSheetAssetId = p.asset.id;
              await loadExpressionSheetFromDataUrl(durl);
            }
          } catch {
            // gallery refresh already captured asset
          }
        }
        appStore.toast(
          'ok',
          i18n.locale === 'en' ? 'MCP character task complete' : 'AI Agent 角色工坊生成完成'
        );
      } else if (p.kind === 'character_cancelled') {
        if (mcpCharTimer) {
          clearInterval(mcpCharTimer);
          mcpCharTimer = null;
        }
        isGenerating = false;
        mcpCharTask = null;
        appStore.toast(
          'info',
          i18n.locale === 'en' ? 'MCP character task cancelled' : '已手动中止 AI Agent 角色生成'
        );
      } else if (p.kind === 'character_failed') {
        if (mcpCharTimer) {
          clearInterval(mcpCharTimer);
          mcpCharTimer = null;
        }
        isGenerating = false;
        mcpCharTask = null;
        appStore.toast('err', p.error || 'MCP character generation failed');
      } else if (p.kind === 'pose_updated') {
        activeModule = 'spritesheet';
        await loadPoseClips();
        if (p.posePath) {
          try {
            spritePoseRefDataUrl = await api.readImageDataUrl(p.posePath);
            spritePoseRefLabel = p.actionId ? `3D: ${p.actionId}` : 'MCP 3D';
          } catch {
            // ignore
          }
        }
      }
    });

    mcpPollTimer = setInterval(() => {
      void processPendingMcpPoseRequest();
    }, 1500);
  });

  onDestroy(() => {
    if (animTimer) clearInterval(animTimer);
    if (mcpPollTimer) clearInterval(mcpPollTimer);
    if (mcpCharTimer) clearInterval(mcpCharTimer);
    unlistenMcp?.();
    if (typeof window !== 'undefined') {
      window.removeEventListener('keydown', handleWindowKeyDown);
    }
  });

  $effect(() => {
    if (appStore.characterPendingAsset) {
      const pending = appStore.characterPendingAsset;
      appStore.characterPendingAsset = null;
      routeAssetFromExternal(pending, appStore.characterSubMode);
    }
  });

  $effect(() => {
    // 监听视图切入或全局资产版本变动，确保角色工坊底栏资产实时刷新
    const isChar = appStore.activeView === 'character';
    const _rev = appStore.assetsRevision;
    if (isChar && charDraftHydrated) {
      refreshGallery();
    }
  });

  $effect(() => {
    // 切换至序列帧模块时刷新自定义 3D 动作列表
    if (appStore.activeView === 'character' && activeModule === 'spritesheet' && charDraftHydrated) {
      void loadPoseClips();
    }
  });

  $effect(() => {
    const _fps = fps;
    const _playing = isPlaying;
    restartAnimTimer();
    return () => {
      if (animTimer) clearInterval(animTimer);
    };
  });

  $effect(() => {
    if (!charDraftHydrated) return;
    savePersistedState('character', {
      activeModule,
      designTab,
      selectedStyle,
      designAnchorAssetId,
      turnaroundLayout,
      turnaroundPrompt,
      activeTurnaroundTags,
      split1,
      split2,
      showSplitGuides,
      autoCutoutSlices,
      skinPrompt,
      skinLockMode,
      skinCompareSideBySide,
      spriteCharRefAssetId,
      spriteSheetAssetId,
      quickPoseActionId,
      quickPoseCameraId,
      autoCapture3DPose,
      gridPreset,
      sheetRows,
      sheetCols,
      spriteExtraPrompt,
      injectSafeGridGuide,
      spritePixelGridPerFrame,
      spritePixelGridStyle,
      spritePixelAutoCutout,
      spriteRemoveBg,
      spriteSmartIsland,
      spritePreventClip,
      spriteAlignPivot,
      spritePixelClean,
      spriteBaselineRatio,
      fps,
      pingPongLoop,
      onionSkin,
      showPivotGuide,
      previewBackdrop,
      exprCharRefAssetId,
      exprGenMode,
      selectedExprIds,
      exprPortraitSize,
      exprGrid,
      exprPrompt
    });
  });

  async function routeAssetFromExternal(
    asset: AssetItem,
    mode: 'turnaround' | 'outfit' | 'spritesheet' | 'expression'
  ) {
    if (mode === 'spritesheet') {
      activeModule = 'spritesheet';
      if (asset.archetype === 'sprite_sheet') {
        await loadSpriteSheetAsset(asset, true);
      } else {
        await setSpriteCharRefFromAsset(asset, true);
      }
    } else if (mode === 'expression') {
      activeModule = 'expression';
      await setExprCharRefFromAsset(asset, true);
    } else {
      activeModule = 'turnaround_skin';
      designTab = mode === 'outfit' ? 'skin' : 'turnaround';
      await setDesignAnchorFromAsset(asset, true);
    }
  }

  function restartAnimTimer() {
    if (animTimer) clearInterval(animTimer);
    if (!isPlaying) return;
    const intervalMs = Math.max(30, Math.round(1000 / Math.max(1, fps)));
    animTimer = setInterval(() => {
      const total = enabledFrames.length;
      if (total <= 1) {
        currentFrameIdx = 0;
        return;
      }
      if (pingPongLoop) {
        let next = currentFrameIdx + animDirection;
        if (next >= total) {
          animDirection = -1;
          next = Math.max(0, total - 2);
        } else if (next < 0) {
          animDirection = 1;
          next = Math.min(total - 1, 1);
        }
        currentFrameIdx = next;
      } else {
        currentFrameIdx = (currentFrameIdx + 1) % total;
      }
    }, intervalMs);
  }

  async function refreshGallery() {
    try {
      const proj = charProjectFilter === '_all' ? undefined : charProjectFilter;
      galleryAssets = await api.listAssets(proj, 80);
    } catch {
      // ignore
    }
  }

  function loadHtmlImage(src: string): Promise<HTMLImageElement> {
    return new Promise((resolve, reject) => {
      const img = new Image();
      img.onload = () => resolve(img);
      img.onerror = () => reject(new Error('Failed to decode image'));
      img.src = src;
    });
  }

  function getSliceViewLabel(item: TurnaroundSliceItem): string {
    return item.key === 'front'
      ? i18n.t('char_view_front')
      : item.key === 'side'
        ? i18n.t('char_view_side')
        : i18n.t('char_view_back');
  }

  // ============================================================================
  // Independent Asset Loaders for Module 1, Module 2, Module 3
  // ============================================================================
  async function setDesignAnchorFromAsset(asset: AssetItem, showToast = true) {
    try {
      const durl = await api.readImageDataUrl(asset.filePath);
      designAnchorDataUrl = durl;
      designAnchorLabel = asset.prompt || asset.id;
      designAnchorAssetId = asset.id;
      turnaroundAssetId = asset.id;
      await loadTurnaroundFromDataUrl(durl);
      if (showToast) {
        appStore.toast(
          'ok',
          i18n.locale === 'en'
            ? 'Loaded as Turnaround & Skinning anchor character'
            : '已载入「三视图与换肤工坊」设为基准角色'
        );
      }
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to load character image' : '加载角色图像失败')
      );
    }
  }

  async function setSpriteCharRefFromAsset(asset: AssetItem, showToast = true) {
    try {
      const durl = await api.readImageDataUrl(asset.filePath);
      spriteCharRefDataUrl = durl;
      spriteCharRefLabel = asset.prompt || asset.id;
      spriteCharRefAssetId = asset.id;
      if (showToast) {
        appStore.toast(
          'ok',
          i18n.locale === 'en'
            ? 'Set as Sprite Sheet character reference'
            : '已设为「序列帧生图」的角色外观参考图'
        );
      }
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to load reference image' : '加载参考图失败')
      );
    }
  }

  async function loadSpriteSheetAsset(asset: AssetItem, showToast = true) {
    try {
      const durl = await api.readImageDataUrl(asset.filePath);
      spriteSheetAssetId = asset.id;
      await loadSpriteSheetFromDataUrl(durl);
      if (showToast) {
        appStore.toast(
          'ok',
          i18n.locale === 'en'
            ? 'Loaded sprite sheet and applied smart anti-clip slicing'
            : '已载入序列帧大图并执行防出界智能切帧'
        );
      }
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to load sprite sheet' : '加载序列帧大图失败')
      );
    }
  }

  async function setExprCharRefFromAsset(asset: AssetItem, showToast = true) {
    try {
      const durl = await api.readImageDataUrl(asset.filePath);
      exprCharRefDataUrl = durl;
      exprCharRefLabel = asset.prompt || asset.id;
      exprCharRefAssetId = asset.id;
      if (showToast) {
        appStore.toast(
          'ok',
          i18n.locale === 'en'
            ? 'Set as Expression Sheet character reference'
            : '已设为「表情差分」角色参考图'
        );
      }
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to load reference image' : '加载参考图失败')
      );
    }
  }

  function openCharContextMenu(e: MouseEvent, asset: AssetItem) {
    e.preventDefault();
    e.stopPropagation();
    const x = Math.max(12, Math.min(e.clientX, window.innerWidth - 240));
    const y = Math.max(12, Math.min(e.clientY, window.innerHeight - 310));
    charContextMenu = { x, y, asset };
  }

  async function openAssetInLightbox(target: AssetItem) {
    try {
      const durl = await api.readImageDataUrl(target.filePath);
      previewLightbox = {
        title: target.prompt || target.filePath,
        dataUrl: durl,
        width: target.width,
        height: target.height
      };
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to load image' : '读取图片失败')
      );
    }
  }

  async function handleExportLightboxPng() {
    if (!previewLightbox) return;
    try {
      const ts = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
      const safeTitle =
        previewLightbox.title
          .replace(/[^\p{L}\p{N}_-]+/gu, '_')
          .replace(/^_+|_+$/g, '')
          .slice(0, 32) || 'character_preview';
      const outPath = await api.exportStudioPng(
        previewLightbox.dataUrl,
        `${safeTitle}_${ts}.png`,
        true
      );
      appStore.toast(
        'ok',
        i18n.locale === 'en' ? `Exported PNG: ${outPath}` : `已导出 PNG: ${outPath}`
      );
    } catch (e: any) {
      appStore.toast('err', e?.message ?? (i18n.locale === 'en' ? 'Export failed' : '导出失败'));
    }
  }

  async function handleDeleteGalleryAsset(target: AssetItem) {
    try {
      await api.deleteAsset(target.id);
      galleryAssets = galleryAssets.filter((a) => a.id !== target.id);
      if (designAnchorAssetId === target.id) {
        designAnchorDataUrl = '';
        designAnchorLabel = '';
        designAnchorAssetId = '';
      }
      if (turnaroundAssetId === target.id) {
        turnaroundCanvas = null;
        turnaroundDataUrl = '';
        turnaroundWidth = 0;
        turnaroundHeight = 0;
        turnaroundAssetId = '';
        slicedViews = [];
      }
      if (skinResultAsset?.id === target.id) {
        skinResultAsset = null;
        skinResultDataUrl = '';
      }
      if (spriteCharRefAssetId === target.id) {
        spriteCharRefDataUrl = '';
        spriteCharRefLabel = '';
        spriteCharRefAssetId = '';
      }
      if (spriteSheetAssetId === target.id) {
        spriteSheetCanvas = null;
        spriteSheetDataUrl = '';
        spriteSheetAssetId = '';
        spriteFrames = [];
        frameTweaks = [];
      }
      if (exprCharRefAssetId === target.id) {
        exprCharRefDataUrl = '';
        exprCharRefLabel = '';
        exprCharRefAssetId = '';
      }
      if (exprSheetAssetId === target.id) {
        exprSheetCanvas = null;
        exprSheetDataUrl = '';
        exprSheetAssetId = '';
        exprFrames = [];
      }
      exprPortraitResults = exprPortraitResults.filter((r) => r.asset?.id !== target.id);
      await appStore.refreshProjects();
      appStore.notifyAssetsChanged();
      appStore.toast('ok', i18n.locale === 'en' ? 'Image deleted' : '已删除图片');
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to delete image' : '删除图片失败')
      );
    }
  }

  // ============================================================================
  // Module 1 Logic: Turnaround & Skinning
  // ============================================================================
  async function loadTurnaroundFromDataUrl(durl: string) {
    const im = await loadHtmlImage(durl);
    const cv = document.createElement('canvas');
    cv.width = im.naturalWidth || im.width;
    cv.height = im.naturalHeight || im.height;
    cv.getContext('2d', { willReadFrequently: true })!.drawImage(im, 0, 0);

    turnaroundCanvas = cv;
    turnaroundDataUrl = durl;
    turnaroundWidth = cv.width;
    turnaroundHeight = cv.height;

    const [s1, s2] = detectTurnaroundSplits(cv);
    split1 = s1;
    split2 = s2;
    rebuildTurnaroundSlices();
  }

  function rebuildTurnaroundSlices() {
    if (!turnaroundCanvas) {
      slicedViews = [];
      return;
    }
    slicedViews = sliceTurnaroundViews(turnaroundCanvas, split1, split2, autoCutoutSlices, 34);
  }

  function handleAutoDetectSplits() {
    if (!turnaroundCanvas) return;
    const [s1, s2] = detectTurnaroundSplits(turnaroundCanvas);
    split1 = s1;
    split2 = s2;
    rebuildTurnaroundSlices();
    appStore.toast(
      'ok',
      i18n.locale === 'en'
        ? 'Automatically detected Front / Side / Back split guides'
        : '已自动识别正 / 侧 / 背空白分界线'
    );
  }

  async function handleSaveTurnaroundSlicesToLib() {
    if (slicedViews.length === 0 || isSavingSlices) return;
    isSavingSlices = true;
    try {
      const targetProj =
        charProjectFilter === '_all'
          ? appStore.settings?.activeProject || ''
          : charProjectFilter;
      let firstSaved: AssetItem | null = null;
      for (const item of slicedViews) {
        const viewLabel = getSliceViewLabel(item);
        const saved = await api.saveStudioAsset(
          item.dataUrl,
          targetProj,
          'character_card',
          `${turnaroundPrompt.trim() || 'Character'} [${viewLabel}]`
        );
        if (!firstSaved) firstSaved = saved;
      }
      await Promise.all([refreshGallery(), appStore.refreshProjects()]);
      appStore.notifyAssetsChanged();
      appStore.toast(
        'ok',
        i18n.locale === 'en'
          ? 'Saved Front / Side / Back sliced views to project library'
          : '已将正 / 侧 / 背三张独立透明底视图存入项目资产库'
      );
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to save sliced views' : '保存切分视图失败')
      );
    } finally {
      isSavingSlices = false;
    }
  }

  async function handleExportSingleView(item: TurnaroundSliceItem) {
    try {
      const ts = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
      const outPath = await api.exportStudioPng(
        item.dataUrl,
        `char_${item.key}_${item.width}x${item.height}_${ts}.png`,
        true
      );
      const viewLabel = getSliceViewLabel(item);
      appStore.toast(
        'ok',
        i18n.locale === 'en' ? `Exported ${viewLabel}: ${outPath}` : `已导出 ${viewLabel}: ${outPath}`
      );
    } catch (e: any) {
      appStore.toast('err', e?.message ?? (i18n.locale === 'en' ? 'Export failed' : '导出失败'));
    }
  }

  function toggleTurnaroundTag(id: string) {
    if (activeTurnaroundTags.includes(id)) {
      activeTurnaroundTags = activeTurnaroundTags.filter((x) => x !== id);
    } else {
      activeTurnaroundTags = [...activeTurnaroundTags, id];
    }
  }

  async function handleGenerateTurnaround() {
    if (isGenerating) return;
    const prof = appStore.activeProfile;
    if (!prof || !prof.hasKey) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please configure a valid API Key in Settings first'
          : '请先在设置中配置有效的生图 API Key'
      );
      appStore.openSettings('providers');
      return;
    }
    if (!turnaroundPrompt.trim() && !designAnchorDataUrl) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please enter a character description or select a reference image first'
          : '请输入角色设定描述，或先选定一张角色参考图'
      );
      return;
    }

    isGenerating = true;
    try {
      const targetProj =
        charProjectFilter === '_all'
          ? appStore.settings?.activeProject || ''
          : charProjectFilter;

      const tagRules = TURNAROUND_MODIFIERS.filter((m) => activeTurnaroundTags.includes(m.id))
        .map((m) => m.snippet)
        .join(', ');

      const layoutRule =
        turnaroundLayout === '3view_horiz'
          ? 'Character turnaround reference sheet, three full-body views of the EXACT SAME character arranged side-by-side horizontally from left to right: [Front View] on the left, [Side Profile View] in the center, and [Back View] on the right. Equal head-to-toe height across all 3 views, generous white margin between views, complete head and feet visible without clipping.'
          : 'Single full-body game character concept design illustration, centered standing pose, complete head-to-toe view with safe margin.';

      const compiledPrompt = [
        layoutRule,
        tagRules,
        turnaroundPrompt.trim() || 'Generate a clean full-body turnaround sheet based on the reference character.'
      ]
        .filter(Boolean)
        .join('\n');

      const res = await api.generateCharacterAsset({
        profileId: prof.id,
        model: prof.apiModel,
        subMode: 'turnaround',
        prompt: compiledPrompt,
        stylePrompt: getStylePrompt(),
        size: turnaroundLayout === '3view_horiz' ? '1536x1024' : '1024x1024',
        project: targetProj,
        archetype: 'character_card',
        anchorDataUrl: designAnchorDataUrl || null,
        secondaryRefDataUrl: null
      });

      await Promise.all([refreshGallery(), appStore.refreshProjects()]);
      appStore.notifyAssetsChanged();
      designAnchorDataUrl = res.imageDataUrl;
      designAnchorLabel =
        turnaroundPrompt.trim() || (i18n.locale === 'en' ? 'Character Turnaround' : '角色三视图设定');
      designAnchorAssetId = res.asset.id;
      turnaroundAssetId = res.asset.id;
      await loadTurnaroundFromDataUrl(res.imageDataUrl);
      appStore.toast(
        'ok',
        i18n.locale === 'en'
          ? 'Character turnaround generated and auto-split into Front / Side / Back'
          : '角色三视图设定生成完成，已自动识别正/侧/背切分线'
      );
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Turnaround generation failed' : '三视图生成失败')
      );
    } finally {
      isGenerating = false;
    }
  }

  async function handleGenerateSkinVariant() {
    if (isGenerating) return;
    const prof = appStore.activeProfile;
    if (!prof || !prof.hasKey) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please configure a valid API Key in Settings first'
          : '请先在设置中配置有效的生图 API Key'
      );
      appStore.openSettings('providers');
      return;
    }
    if (!designAnchorDataUrl) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please select an Identity Anchor character from the filmstrip or upload one first'
          : '请先在上方或从底部资产栏选定一张「基准角色图」作为换肤锚点'
      );
      return;
    }
    if (!skinPrompt.trim() && !skinExtraOutfitRefDataUrl) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please enter a new outfit description or select a skin theme preset'
          : '请输入新服装/皮肤描述，或点选上方快捷换肤主题'
      );
      return;
    }

    isGenerating = true;
    try {
      const targetProj =
        charProjectFilter === '_all'
          ? appStore.settings?.activeProject || ''
          : charProjectFilter;

      const targetSize =
        skinLockMode === 'new_turnaround'
          ? '1536x1024'
          : skinLockMode === 'new_portrait'
            ? '1024x1024'
            : turnaroundWidth > turnaroundHeight * 1.2
              ? '1536x1024'
              : '1024x1024';

      const layoutConstraint =
        skinLockMode === 'keep_layout'
          ? 'Strictly preserve the exact layout, camera angle, pose, and view arrangement from Image 1.'
          : skinLockMode === 'new_turnaround'
            ? 'Arrange as a horizontal 3-view character turnaround sheet (Front, Side, Back views side-by-side).'
            : 'Render as a single full-body standing character concept portrait.';

      const compiledPrompt = [
        'CHARACTER IDENTITY LOCK: Strictly preserve the character identity from Image 1 — keep the exact same face, facial features, hairstyle, hair color, body proportions, head-to-body ratio, and art style.',
        layoutConstraint,
        `OUTFIT / SKIN REPLACEMENT: Replace ONLY the character's outfit, armor, and accessories with: ${skinPrompt.trim() || 'the outfit design shown in Image 2'}.`
      ].join('\n');

      const res = await api.generateCharacterAsset({
        profileId: prof.id,
        model: prof.apiModel,
        subMode: 'outfit',
        prompt: compiledPrompt,
        stylePrompt: getStylePrompt(),
        size: targetSize,
        project: targetProj,
        archetype: 'character_card',
        anchorDataUrl: designAnchorDataUrl,
        secondaryRefDataUrl: skinExtraOutfitRefDataUrl || null
      });

      await Promise.all([refreshGallery(), appStore.refreshProjects()]);
      appStore.notifyAssetsChanged();
      skinResultAsset = res.asset;
      skinResultDataUrl = res.imageDataUrl;
      appStore.toast(
        'ok',
        i18n.locale === 'en' ? 'Identity-locked skin variant generated' : '角色同模换肤派生完成'
      );
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Skin variant generation failed' : '换肤派生生成失败')
      );
    } finally {
      isGenerating = false;
    }
  }

  // ============================================================================
  // Module 2 Logic: Sprite Sheet & Anti-Out-of-Bounds Slicer
  // ============================================================================
  function handleGridPresetChange(preset: string) {
    gridPreset = preset;
    if (preset === '1x4') {
      sheetRows = 1;
      sheetCols = 4;
    } else if (preset === '1x6') {
      sheetRows = 1;
      sheetCols = 6;
    } else if (preset === '2x2') {
      sheetRows = 2;
      sheetCols = 2;
    } else if (preset === '2x3') {
      sheetRows = 2;
      sheetCols = 3;
    } else if (preset === '2x4') {
      sheetRows = 2;
      sheetCols = 4;
    } else if (preset === '3x3') {
      sheetRows = 3;
      sheetCols = 3;
    }
    rebuildSpriteFrames();
  }

  async function loadSpriteSheetFromDataUrl(durl: string, preSnapped = false) {
    const im = await loadHtmlImage(durl);
    const cv = document.createElement('canvas');
    cv.width = im.naturalWidth || im.width;
    cv.height = im.naturalHeight || im.height;
    cv.getContext('2d', { willReadFrequently: true })!.drawImage(im, 0, 0);

    spritePreSnappedByGuide = preSnapped;
    spriteSheetCanvas = cv;
    spriteSheetDataUrl = durl;
    frameTweaks = Array.from({ length: sheetRows * sheetCols }, () => ({
      dx: 0,
      dy: 0,
      enabled: true,
      expandLeft: 0,
      expandRight: 0,
      expandTop: 0,
      expandBottom: 0
    }));
    rebuildSpriteFrames();
  }

  function rebuildSpriteFrames() {
    if (!spriteSheetCanvas) {
      spriteFrames = [];
      return;
    }
    const total = sheetRows * sheetCols;
    if (frameTweaks.length !== total) {
      frameTweaks = Array.from({ length: total }, (_, i) =>
        frameTweaks[i] ?? {
          dx: 0,
          dy: 0,
          enabled: true,
          expandLeft: 0,
          expandRight: 0,
          expandTop: 0,
          expandBottom: 0
        }
      );
    }
    spriteFrames = sliceAndAlignSpriteSheet(spriteSheetCanvas, {
      rows: sheetRows,
      cols: sheetCols,
      removeBg: spriteRemoveBg,
      bgTolerance: 34,
      alignPivot: spriteAlignPivot,
      preserveVerticalArc: spritePreserveArc,
      baselineRatio: spriteBaselineRatio,
      pixelClean: spritePixelClean && !spritePreSnappedByGuide,
      smartIslandSlice: spriteSmartIsland,
      preventClipping: spritePreventClip,
      frameTweaks
    });
    if (currentFrameIdx >= enabledFrames.length) {
      currentFrameIdx = 0;
    }
  }

  function nudgeCurrentFrame(dx: number, dy: number) {
    const active = activeDisplayFrame;
    if (!active) return;
    const idx = active.index;
    frameTweaks = frameTweaks.map((t, i) =>
      i === idx ? { ...t, dx: t.dx + dx, dy: t.dy + dy } : t
    );
    rebuildSpriteFrames();
  }

  function resetCurrentFramePos() {
    const active = activeDisplayFrame;
    if (!active) return;
    const idx = active.index;
    frameTweaks = frameTweaks.map((t, i) =>
      i === idx ? { ...t, dx: 0, dy: 0 } : t
    );
    rebuildSpriteFrames();
  }

  function adjustCurrentFrameCrop(side: 'left' | 'right' | 'top' | 'bottom', delta: number) {
    const active = activeDisplayFrame;
    if (!active) return;
    const idx = active.index;
    frameTweaks = frameTweaks.map((t, i) => {
      if (i !== idx) return t;
      const curL = t.expandLeft ?? 0;
      const curR = t.expandRight ?? 0;
      const curT = t.expandTop ?? 0;
      const curB = t.expandBottom ?? 0;
      return {
        ...t,
        expandLeft: side === 'left' ? Math.max(-200, Math.min(300, curL + delta)) : curL,
        expandRight: side === 'right' ? Math.max(-200, Math.min(300, curR + delta)) : curR,
        expandTop: side === 'top' ? Math.max(-200, Math.min(300, curT + delta)) : curT,
        expandBottom: side === 'bottom' ? Math.max(-200, Math.min(300, curB + delta)) : curB
      };
    });
    rebuildSpriteFrames();
  }

  function resetCurrentFrameCrop() {
    const active = activeDisplayFrame;
    if (!active) return;
    const idx = active.index;
    frameTweaks = frameTweaks.map((t, i) =>
      i === idx
        ? {
            ...t,
            expandLeft: 0,
            expandRight: 0,
            expandTop: 0,
            expandBottom: 0
          }
        : t
    );
    rebuildSpriteFrames();
  }

  function toggleFrameEnabled(idx: number) {
    frameTweaks = frameTweaks.map((t, i) =>
      i === idx ? { ...t, enabled: !t.enabled } : t
    );
  }

  async function handleGenerateSpriteSheet() {
    if (isGenerating) return;
    const prof = appStore.activeProfile;
    if (!prof || !prof.hasKey) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please configure a valid API Key in Settings first'
          : '请先在设置中配置有效的生图 API Key'
      );
      appStore.openSettings('providers');
      return;
    }

    const willAutoCapturePose =
      quickPoseActionId !== 'none' && autoCapture3DPose && !spritePoseRefIsManual;
    if (!willAutoCapturePose && !spritePoseRefDataUrl && !spriteExtraPrompt.trim()) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Free Motion mode: enter your character & action description below or select a 3D action template'
          : '当前为「自由动作」，请在下方提示词框输入角色与动作描述，或选择 3D 动作模板'
      );
      return;
    }
    if (!spriteCharRefDataUrl && !spriteExtraPrompt.trim()) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please select a character reference or enter a character & action description'
          : '请选定一张「角色外观参考图」或在提示词框输入角色与动作描述'
      );
      return;
    }

    isGenerating = true;
    try {
      const targetProj =
        charProjectFilter === '_all'
          ? appStore.settings?.activeProject || ''
          : charProjectFilter;

      const totalFrames = sheetRows * sheetCols;
      const sheetSize = sheetCols > sheetRows ? '1536x1024' : '1024x1024';
      const [targetW, targetH] = sheetSize === '1536x1024' ? [1536, 1024] : [1024, 1024];

      let selectedClipMeta: PoseActionClip | undefined;
      if (willAutoCapturePose) {
        const autoPose = build3DPoseRefForClip(
          quickPoseActionId,
          quickPoseCameraId,
          sheetRows,
          sheetCols,
          targetW,
          targetH
        );
        if (autoPose) {
          spritePoseRefDataUrl = autoPose.dataUrl;
          spritePoseRefLabel = autoPose.label;
          selectedClipMeta = autoPose.clip;
        }
      } else if (quickPoseActionId !== 'none' && !spritePoseRefIsManual) {
        selectedClipMeta =
          allPoseClips.find((c) => c.id === quickPoseActionId) ??
          BUILTIN_POSE_CLIPS.find((c) => c.id === quickPoseActionId);
      }

      const effectivePoseRef = spritePoseRefDataUrl;
      const usePixelCheckerGuide =
        (selectedStyle === 'pixel' || spritePixelClean) && spritePixelGridPerFrame > 0;
      const shortSideCells = usePixelCheckerGuide
        ? Math.min(
            256,
            Math.max(32, (targetW >= targetH ? sheetRows : sheetCols) * spritePixelGridPerFrame)
          )
        : null;

      let primaryRef: string | null = null;
      let secondaryRef: string | null = null;
      if (usePixelCheckerGuide) {
        // Backend generates a frame-aligned micro-contrast checkerboard canvas (and overlays 3D pose if present)
        primaryRef = spriteCharRefDataUrl || null;
        secondaryRef = effectivePoseRef || null;
      } else {
        primaryRef = spriteCharRefDataUrl || effectivePoseRef || null;
        secondaryRef = spriteCharRefDataUrl && effectivePoseRef ? effectivePoseRef : null;
        if (!effectivePoseRef && injectSafeGridGuide) {
          const gridGuideUrl = buildSafeGridGuideDataUrl(sheetRows, sheetCols, targetW, targetH);
          if (primaryRef) {
            secondaryRef = gridGuideUrl;
          } else {
            primaryRef = gridGuideUrl;
          }
        }
      }

      const padRule = usePixelCheckerGuide
        ? 'untouched micro-checkerboard background padding'
        : 'white padding';

      const promptParts = [
        '2D game sprite sheet of sequential character animation frames, uniform phase progression with distinct limb silhouette changes between every consecutive frame (strictly NO duplicate or near-identical adjacent poses).',
        selectedClipMeta
          ? `TARGET ACTION MOTION: ${selectedClipMeta.nameEn || selectedClipMeta.name}.`
          : '',
        spriteExtraPrompt.trim() ? `USER ACTION & CHARACTER SPECIFICATION: ${spriteExtraPrompt.trim()}` : '',
        effectivePoseRef
          ? '3D POSE SKELETON CONDITIONING: Strictly follow the sequential keyframe poses, camera perspective, head-to-body ratio, and limb choreography shown in the 3D color-coded stickman reference grid (cyan = left arm/leg, coral/amber = right arm/leg, lime = weapon, slate = torso/head), while replacing the stickman with the full character design!'
          : '',
        `GRID & SAFE MARGIN RULE: Arrange strictly as a clean ${sheetRows} rows by ${sheetCols} columns grid (${totalFrames} sequential frames total, reading left-to-right, top-to-bottom). Keep each frame's character AND extended weapon/slash effects strictly inside the center 70% safe zone of its own cell with at least 15% ${padRule} around all 4 sides of every cell — NEVER touch the canvas border or cross into adjacent cells! Do NOT draw visible grid lines or numbers.`,
        spriteCharRefDataUrl
          ? 'Strictly keep the exact same character design, proportions, colors, and outfit from the reference character image across all frames.'
          : ''
      ].filter(Boolean);

      const res = await api.generateCharacterAsset({
        profileId: prof.id,
        model: prof.apiModel,
        subMode: 'spritesheet',
        prompt: promptParts.join('\n'),
        stylePrompt: getStylePrompt(),
        size: sheetSize,
        project: targetProj,
        archetype: 'sprite_sheet',
        anchorDataUrl: primaryRef,
        secondaryRefDataUrl: secondaryRef,
        pixelGridSize: shortSideCells,
        pixelGridStyle: usePixelCheckerGuide ? spritePixelGridStyle : undefined,
        pixelAutoSnap: usePixelCheckerGuide ? true : undefined,
        pixelAutoCutout: usePixelCheckerGuide ? spritePixelAutoCutout : undefined,
        sheetRows,
        sheetCols
      });

      await Promise.all([refreshGallery(), appStore.refreshProjects()]);
      appStore.notifyAssetsChanged();
      spriteSheetAssetId = res.asset.id;
      await loadSpriteSheetFromDataUrl(
        res.imageDataUrl,
        Boolean(res.via?.includes('[grid-'))
      );
      appStore.toast(
        'ok',
        i18n.locale === 'en'
          ? `Sprite sheet generated & aligned (${enabledFrames.length} frames)`
          : `序列帧生成完成：已自动执行连通域防越界切帧与安全画布校准 (${enabledFrames.length} 帧)`
      );
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Sprite sheet generation failed' : '序列帧生成失败')
      );
    } finally {
      isGenerating = false;
    }
  }

  async function handleExportAlignedSpriteSheet() {
    if (enabledFrames.length === 0) return;
    try {
      const sheetCv = composeAlignedSpriteSheet(enabledFrames, sheetCols);
      const durl = sheetCv.toDataURL('image/png');
      const ts = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
      const actionTag = quickPoseActionId !== 'none' ? quickPoseActionId : 'custom';
      const outPath = await api.exportStudioPng(
        durl,
        `spritesheet_${actionTag}_${enabledFrames.length}f_${sheetCv.width}x${sheetCv.height}_${ts}.png`,
        true
      );
      appStore.toast(
        'ok',
        i18n.locale === 'en'
          ? `Exported aligned sprite sheet (${sheetCv.width}×${sheetCv.height}): ${outPath}`
          : `已导出标准对齐精灵表 (${sheetCv.width}×${sheetCv.height}): ${outPath}`
      );
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to export sprite sheet' : '导出精灵表失败')
      );
    }
  }

  async function handleSaveAlignedSheetToLibrary() {
    if (enabledFrames.length === 0) return;
    try {
      const sheetCv = composeAlignedSpriteSheet(enabledFrames, sheetCols);
      const durl = sheetCv.toDataURL('image/png');
      const targetProj =
        charProjectFilter === '_all'
          ? appStore.settings?.activeProject || ''
          : charProjectFilter;
      const actionTag = quickPoseActionId !== 'none' ? quickPoseActionId : 'custom';
      await api.saveStudioAsset(
        durl,
        targetProj,
        'sprite_sheet',
        `SpriteSheet [${actionTag} ${enabledFrames.length}F Aligned]`
      );
      await Promise.all([refreshGallery(), appStore.refreshProjects()]);
      appStore.notifyAssetsChanged();
      appStore.toast(
        'ok',
        i18n.locale === 'en'
          ? 'Saved aligned sprite sheet to project library'
          : '已将防出界校准后的透明底精灵表存入项目资产库'
      );
    } catch (e: any) {
      appStore.toast('err', e?.message ?? (i18n.locale === 'en' ? 'Save failed' : '保存失败'));
    }
  }

  async function handleExportCurrentFrame() {
    if (!activeDisplayFrame) return;
    try {
      const ts = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
      const outPath = await api.exportStudioPng(
        activeDisplayFrame.dataUrl,
        `frame_${activeDisplayFrame.index + 1}_${activeDisplayFrame.width}x${activeDisplayFrame.height}_${ts}.png`,
        true
      );
      appStore.toast(
        'ok',
        i18n.locale === 'en'
          ? `Exported frame #${activeDisplayFrame.index + 1}: ${outPath}`
          : `已导出第 #${activeDisplayFrame.index + 1} 帧: ${outPath}`
      );
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Failed to export frame' : '导出单帧失败')
      );
    }
  }

  // ============================================================================
  // Module 3 Logic: Expression Sheet Studio
  // ============================================================================
  async function loadExpressionSheetFromDataUrl(durl: string) {
    const im = await loadHtmlImage(durl);
    const cv = document.createElement('canvas');
    cv.width = im.naturalWidth || im.width;
    cv.height = im.naturalHeight || im.height;
    cv.getContext('2d', { willReadFrequently: true })!.drawImage(im, 0, 0);
    exprSheetCanvas = cv;
    exprSheetDataUrl = durl;
    rebuildExpressionSlices();
  }

  function rebuildExpressionSlices() {
    if (!exprSheetCanvas) {
      exprFrames = [];
      return;
    }
    const [r, c] = exprGrid === '2x2' ? [2, 2] : [2, 3];
    exprFrames = sliceAndAlignSpriteSheet(exprSheetCanvas, {
      rows: r,
      cols: c,
      removeBg: true,
      bgTolerance: 34,
      alignPivot: false,
      pixelClean: false,
      smartIslandSlice: true,
      preventClipping: true
    });
  }

  function toggleExprPreset(id: string) {
    if (selectedExprIds.includes(id)) {
      selectedExprIds = selectedExprIds.filter((x) => x !== id);
    } else {
      selectedExprIds = [...selectedExprIds, id];
    }
  }

  async function resolveExprPortraitSize(): Promise<'1024x1536' | '1024x1024' | '1536x1024'> {
    if (exprPortraitSize !== 'auto') return exprPortraitSize;
    if (exprCharRefDataUrl) {
      try {
        const im = await loadHtmlImage(exprCharRefDataUrl);
        const w = im.naturalWidth || im.width;
        const h = im.naturalHeight || im.height;
        if (w > 0 && h > 0) {
          const ratio = w / h;
          if (ratio >= 1.2) return '1536x1024';
          if (ratio <= 0.82) return '1024x1536';
          return '1024x1024';
        }
      } catch {
        // ignore decode error and fall back to portrait default
      }
    }
    return '1024x1536';
  }

  async function handleExportExprPortrait(item: { id: string; label: string; dataUrl: string }) {
    try {
      const ts = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
      const safeLabel =
        item.label
          .replace(/[^\p{L}\p{N}_-]+/gu, '_')
          .replace(/^_+|_+$/g, '')
          .slice(0, 24) || 'expr';
      const outPath = await api.exportStudioPng(item.dataUrl, `expr_${safeLabel}_${ts}.png`, true);
      appStore.toast(
        'ok',
        i18n.locale === 'en' ? `Exported ${item.label}: ${outPath}` : `已导出 ${item.label}: ${outPath}`
      );
    } catch (e: any) {
      appStore.toast('err', e?.message ?? (i18n.locale === 'en' ? 'Export failed' : '导出失败'));
    }
  }

  async function handleGenerateExpressionSheet() {
    if (isGenerating) return;
    const prof = appStore.activeProfile;
    if (!prof || !prof.hasKey) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please configure a valid API Key in Settings first'
          : '请先在设置中配置有效的生图 API Key'
      );
      appStore.openSettings('providers');
      return;
    }

    const targetProj =
      charProjectFilter === '_all'
        ? appStore.settings?.activeProject || ''
        : charProjectFilter;

    if (exprGenMode === 'portraits') {
      const customTokens = exprPrompt
        .split(/[,，\n;；]+/)
        .map((s) => s.trim())
        .filter(Boolean);
      const presetItems = EXPRESSION_PRESETS.filter((p) => selectedExprIds.includes(p.id)).map(
        (p) => ({
          label: i18n.locale === 'en' ? p.labelEn : p.label,
          promptExpr: `${p.labelEn} (${p.promptDesc})`
        })
      );
      const customItems = customTokens.map((t) => ({
        label: t,
        promptExpr: t
      }));
      const exprList = [...presetItems, ...customItems];

      if (exprList.length === 0) {
        appStore.toast(
          'err',
          i18n.locale === 'en'
            ? 'Please select at least one expression preset or enter custom expressions'
            : '请至少点选一个表情预设，或在输入框填写自定义表情名称'
        );
        return;
      }
      if (!exprCharRefDataUrl && !exprPrompt.trim()) {
        appStore.toast(
          'err',
          i18n.locale === 'en'
            ? 'Please select a reference character portrait first'
            : '请先上传或从图库选定一张「角色参考立绘」'
        );
        return;
      }

      isGenerating = true;
      exprProgressText = '';
      let generatedCount = 0;
      try {
        const resolvedSize = await resolveExprPortraitSize();
        for (let i = 0; i < exprList.length; i++) {
          const item = exprList[i]!;
          exprProgressText =
            i18n.locale === 'en'
              ? `Generating ${i + 1}/${exprList.length}: ${item.label}...`
              : `正在生成第 ${i + 1}/${exprList.length} 张：${item.label}...`;

          const portraitPrompt = `Single Full Character Expression Portrait Variant (NOT a multi-panel grid): Strictly keep the exact same character identity, hairstyle, pose, body framing, camera distance/crop, outfit, and pure flat #FFFFFF white background from the reference image. ONLY modify the facial expression to depict: ${item.promptExpr} (adjust eyes, eyebrows, mouth, and subtle blush/emotion cues only).`;

          const res = await api.generateCharacterAsset({
            profileId: prof.id,
            model: prof.apiModel,
            subMode: 'outfit',
            prompt: portraitPrompt,
            stylePrompt: getStylePrompt(),
            size: resolvedSize,
            project: targetProj,
            archetype: 'character_card',
            anchorDataUrl: exprCharRefDataUrl || null,
            secondaryRefDataUrl: null
          });

          exprPortraitResults = [
            ...exprPortraitResults,
            {
              id: res.asset?.id || `expr_${Date.now()}_${i}`,
              label: item.label,
              dataUrl: res.imageDataUrl,
              asset: res.asset
            }
          ];
          generatedCount++;
          await Promise.all([refreshGallery(), appStore.refreshProjects()]);
          appStore.notifyAssetsChanged();
        }
        appStore.toast(
          'ok',
          i18n.locale === 'en'
            ? `Generated ${generatedCount} expression portrait(s)`
            : `已生成 ${generatedCount} 张同模完整立绘表情差分`
        );
      } catch (e: any) {
        appStore.toast(
          'err',
          e?.message ??
            (i18n.locale === 'en'
              ? 'Expression portrait generation failed'
              : '表情立绘生成失败')
        );
      } finally {
        isGenerating = false;
        exprProgressText = '';
      }
      return;
    }

    if (!exprCharRefDataUrl && !exprPrompt.trim()) {
      appStore.toast(
        'err',
        i18n.locale === 'en'
          ? 'Please select a character reference or enter expression descriptions'
          : '请先选定一张角色参考图，或输入角色与表情描述'
      );
      return;
    }

    isGenerating = true;
    try {
      const [r, c] = exprGrid === '2x2' ? [2, 2] : [2, 3];
      const exprDesc =
        exprPrompt.trim() ||
        (exprGrid === '2x2'
          ? '1. Joyful smile, 2. Angry frown, 3. Sad tearful, 4. Shocked surprised'
          : '1. Joyful smile, 2. Angry frown, 3. Sad tearful, 4. Shocked surprised, 5. Shy blushing, 6. Smug confident');

      const compiled = [
        `2D game character expression sheet arranged as a clean ${r} rows by ${c} columns grid (${r * c} distinct facial expressions of the exact same character bust/head).`,
        'Strictly preserve the character identity, face shape, hairstyle, hair color, and collar outfit across all cells. Keep each bust centered inside its cell with generous white padding and NO grid border lines or text.',
        `Expressions to depict: ${exprDesc}`
      ].join('\n');

      const res = await api.generateCharacterAsset({
        profileId: prof.id,
        model: prof.apiModel,
        subMode: 'turnaround',
        prompt: compiled,
        stylePrompt: getStylePrompt(),
        size: exprGrid === '2x3' ? '1536x1024' : '1024x1024',
        project: targetProj,
        archetype: 'character_card',
        anchorDataUrl: exprCharRefDataUrl || null,
        secondaryRefDataUrl: null
      });

      exprSheetAssetId = res.asset.id;
      await Promise.all([refreshGallery(), appStore.refreshProjects()]);
      appStore.notifyAssetsChanged();
      await loadExpressionSheetFromDataUrl(res.imageDataUrl);
      appStore.toast(
        'ok',
        i18n.locale === 'en'
          ? 'Character expression sheet generated and auto-sliced'
          : '角色多表情差分集生成并自动切分完成'
      );
    } catch (e: any) {
      appStore.toast(
        'err',
        e?.message ?? (i18n.locale === 'en' ? 'Expression sheet generation failed' : '表情差分生成失败')
      );
    } finally {
      isGenerating = false;
    }
  }
</script>

<svelte:window
  onclick={() => {
    if (charContextMenu) charContextMenu = null;
  }}
/>

<div class="flex h-full w-full overflow-hidden bg-ink-0 select-none">
  <!-- LEFT SIDEBAR: Modular Character Forge Hub -->
  <aside
    class="flex w-60 shrink-0 flex-col justify-between border-r border-line bg-ink-1/95 p-3"
  >
    <div class="flex flex-col gap-3">
      <div class="flex items-center justify-between px-1 pt-0.5">
        <div class="flex items-center gap-2">
          <Users size={15} class="text-accent" />
          <span class="text-xs font-extrabold tracking-wide text-fg">
            {i18n.t('char_hub_title')}
          </span>
        </div>
        <span class="rounded bg-accent/15 px-1.5 py-0.5 font-mono text-[9px] font-bold text-accent">
          MODULAR
        </span>
      </div>

      <div class="flex flex-col gap-2">
        {#each CHARACTER_MODULES as mod (mod.id)}
          {@const isActive = activeModule === mod.id}
          <button
            type="button"
            onclick={() => (activeModule = mod.id)}
            class="group flex flex-col gap-1 rounded-xl border p-2.5 text-left transition-all {isActive
              ? 'border-accent bg-accent/12 shadow-sm'
              : 'border-line bg-ink-0/60 hover:border-fg-muted hover:bg-ink-2/60'}"
          >
            <div class="flex items-center justify-between">
              <div class="flex items-center gap-1.5">
                {#if mod.id === 'turnaround_skin'}
                  <Shirt size={14} class={isActive ? 'text-accent' : 'text-fg-muted'} />
                {:else if mod.id === 'spritesheet'}
                  <Film size={14} class={isActive ? 'text-accent' : 'text-fg-muted'} />
                {:else if mod.id === 'pose3d'}
                  <Move3d size={14} class={isActive ? 'text-accent' : 'text-fg-muted'} />
                {:else}
                  <Smile size={14} class={isActive ? 'text-accent' : 'text-fg-muted'} />
                {/if}
                <span class="text-xs font-extrabold {isActive ? 'text-accent' : 'text-fg'}">
                  {i18n.locale === 'en' ? mod.titleEn : mod.title}
                </span>
              </div>
              <span
                class="rounded px-1.5 py-0.5 font-mono text-[9px] font-bold {isActive
                  ? 'bg-accent text-accent-ink'
                  : 'bg-ink-2 text-fg-muted'}"
              >
                {i18n.locale === 'en' ? mod.badgeEn : mod.badge}
              </span>
            </div>
            <p class="text-[10px] leading-relaxed text-fg-muted">
              {i18n.locale === 'en' ? mod.subtitleEn : mod.subtitle}
            </p>
          </button>
        {/each}
      </div>
    </div>

    <!-- Bottom Global Model/Style Card -->
    <div class="flex flex-col gap-2.5 border-t border-line pt-3">
      <div class="flex flex-col gap-1.5">
        <span class="text-[10px] font-bold text-fg-muted">{i18n.t('char_engine_style_label')}</span>
        <ProviderModelPicker />
        <select
          bind:value={selectedStyle}
          class="w-full rounded-lg border border-line bg-ink-0 px-2.5 py-1.5 text-xs font-semibold text-fg outline-none focus:border-accent"
        >
          {#each STYLE_PRESETS as st (st.id)}
            <option value={st.id}>{i18n.t(st.labelKey)}</option>
          {/each}
        </select>
      </div>

      <div class="rounded-lg border border-dashed border-line/80 bg-ink-0/40 px-2.5 py-2 text-[10px] text-fg-dim">
        <div class="flex items-center gap-1.5 font-bold text-fg-muted">
          <PlusCircle size={11} class="text-accent" />
          <span>{i18n.t('char_modular_title')}</span>
        </div>
        <p class="mt-0.5 leading-normal">
          {i18n.t('char_modular_desc')}
        </p>
      </div>
    </div>
  </aside>

  <!-- CENTER & RIGHT: Active Module Workbench + Bottom Asset Filmstrip -->
  <div class="flex min-w-0 flex-1 flex-col overflow-hidden">
    {#if mcpCharTask}
      <div
        class="mx-4 mt-3 flex items-center justify-between gap-3 rounded-xl border border-accent/50 bg-accent/10 px-3.5 py-2 text-xs shadow-sm"
      >
        <div class="flex min-w-0 items-center gap-2">
          <Loader2 size={14} class="shrink-0 animate-spin text-accent" />
          <span class="rounded bg-accent/20 px-1.5 py-0.5 font-mono text-[10px] font-bold text-accent">
            MCP
          </span>
          <span class="shrink-0 font-bold text-fg">
            {i18n.locale === 'en' ? 'AI Agent Generating' : 'AI Agent 生成中'} ({mcpCharTask.elapsedSec}s)
          </span>
          <span class="truncate text-fg-muted">{mcpCharTask.prompt}</span>
        </div>
        <button
          type="button"
          onclick={() => api.cancelMcpTask(mcpCharTask!.taskId)}
          class="flex shrink-0 items-center gap-1 rounded-lg border border-err/60 bg-err/15 px-2.5 py-1 text-[11px] font-bold text-err hover:bg-err hover:text-white"
        >
          <Square size={10} fill="currentColor" />
          <span>{i18n.locale === 'en' ? 'Stop' : '中止'}</span>
        </button>
      </div>
    {/if}
    <!-- ====================================================================== -->
    <!-- MODULE 1: Turnaround & Skinning Studio                                 -->
    <!-- ====================================================================== -->
    {#if activeModule === 'turnaround_skin'}
      <div class="flex min-h-0 flex-1 overflow-hidden">
        <div class="flex min-w-0 flex-1 flex-col overflow-hidden p-4">
          <div class="mb-3 flex items-center justify-between rounded-xl border border-line bg-ink-1 px-3 py-2">
            <div class="flex items-center gap-2">
              <button
                type="button"
                onclick={() => (designTab = 'turnaround')}
                class="flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-extrabold transition-all {designTab ===
                'turnaround'
                  ? 'bg-accent text-accent-ink shadow-sm'
                  : 'text-fg-muted hover:bg-ink-2 hover:text-fg'}"
              >
                <Users size={14} />
                <span>{i18n.t('char_tab_turnaround')}</span>
              </button>
              <button
                type="button"
                onclick={() => (designTab = 'skin')}
                class="flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-extrabold transition-all {designTab ===
                'skin'
                  ? 'bg-accent text-accent-ink shadow-sm'
                  : 'text-fg-muted hover:bg-ink-2 hover:text-fg'}"
              >
                <Shirt size={14} />
                <span>{i18n.t('char_tab_skin')}</span>
              </button>
            </div>

            <div class="flex items-center gap-2">
              <input
                bind:this={designAnchorInputEl}
                type="file"
                accept="image/*"
                class="hidden"
                onchange={(e) => {
                  const f = (e.currentTarget as HTMLInputElement).files?.[0];
                  if (f) {
                    const rd = new FileReader();
                    rd.onload = () => {
                      const durl = String(rd.result || '');
                      designAnchorDataUrl = durl;
                      designAnchorLabel = f.name.replace(/\.[^.]+$/, '');
                      designAnchorAssetId = '';
                      turnaroundAssetId = '';
                      loadTurnaroundFromDataUrl(durl);
                    };
                    rd.readAsDataURL(f);
                  }
                  (e.currentTarget as HTMLInputElement).value = '';
                }}
              />
              {#if designAnchorDataUrl}
                <div class="flex items-center gap-2 rounded-lg border border-accent/40 bg-accent/10 px-2.5 py-1">
                  <img
                    src={designAnchorDataUrl}
                    alt="Design Anchor"
                    class="h-5 w-5 rounded object-cover"
                  />
                  <span class="max-w-[140px] truncate text-[11px] font-bold text-accent">
                    {i18n.t('char_anchor_prefix')}: {designAnchorLabel || 'Locked'}
                  </span>
                  <button
                    type="button"
                    onclick={() => {
                      designAnchorDataUrl = '';
                      designAnchorLabel = '';
                      designAnchorAssetId = '';
                    }}
                    class="text-fg-muted hover:text-err"
                  >
                    <X size={12} />
                  </button>
                </div>
              {/if}
              <button
                type="button"
                onclick={() => designAnchorInputEl?.click()}
                class="flex items-center gap-1 rounded-lg border border-line bg-ink-2 px-2.5 py-1 text-xs font-semibold text-fg hover:border-accent"
              >
                <Upload size={12} />
                <span>{i18n.t('char_upload_ref')}</span>
              </button>
            </div>
          </div>

          {#if designTab === 'turnaround'}
            {#if turnaroundDataUrl}
              <div class="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto">
                <div class="flex flex-col rounded-2xl border border-line bg-ink-1/90 p-3.5 shadow-lg">
                  <div class="mb-2.5 flex flex-wrap items-center justify-between gap-2">
                    <div class="flex items-center gap-2">
                      <Columns3 size={15} class="text-accent" />
                      <span class="text-xs font-extrabold text-fg">
                        {i18n.t('char_split_title')} ({turnaroundWidth}×{turnaroundHeight})
                      </span>
                    </div>
                    <div class="flex flex-wrap items-center gap-2">
                      <label class="flex cursor-pointer items-center gap-1.5 text-xs text-fg-muted">
                        <input
                          type="checkbox"
                          bind:checked={showSplitGuides}
                          class="accent-accent"
                        />
                        <span>{i18n.t('char_show_splits')}</span>
                      </label>
                      <label class="flex cursor-pointer items-center gap-1.5 text-xs text-fg-muted">
                        <input
                          type="checkbox"
                          bind:checked={autoCutoutSlices}
                          onchange={() => rebuildTurnaroundSlices()}
                          class="accent-accent"
                        />
                        <span>{i18n.t('char_auto_cutout')}</span>
                      </label>
                      <button
                        type="button"
                        onclick={handleAutoDetectSplits}
                        class="flex items-center gap-1 rounded-lg border border-line bg-ink-2 px-2.5 py-1 text-xs font-semibold text-fg hover:border-accent"
                      >
                        <Wand2 size={12} class="text-accent" />
                        <span>{i18n.t('char_auto_detect_splits')}</span>
                      </button>
                      <button
                        type="button"
                        onclick={() => {
                          designTab = 'skin';
                          appStore.toast('info', i18n.t('char_send_to_skin'));
                        }}
                        class="flex items-center gap-1 rounded-lg bg-accent px-2.5 py-1 text-xs font-extrabold text-accent-ink"
                      >
                        <Shirt size={12} />
                        <span>{i18n.t('char_send_to_skin')}</span>
                      </button>
                    </div>
                  </div>

                  <div class="relative mx-auto flex max-h-[260px] items-center justify-center overflow-hidden rounded-xl border border-line bg-ink-0 p-2">
                    <button
                      type="button"
                      onclick={() =>
                        (previewLightbox = {
                          title:
                            designAnchorLabel ||
                            (i18n.locale === 'en' ? 'Character Turnaround' : '角色三视图原图'),
                          dataUrl: turnaroundDataUrl,
                          width: turnaroundWidth || undefined,
                          height: turnaroundHeight || undefined
                        })}
                      class="group relative inline-block cursor-zoom-in rounded focus:outline-none"
                    >
                      <img
                        src={turnaroundDataUrl}
                        alt="Turnaround Sheet"
                        class="max-h-[240px] w-auto rounded object-contain"
                      />
                      {#if showSplitGuides}
                        <div
                          class="pointer-events-none absolute top-0 bottom-0 w-0.5 bg-accent shadow-[0_0_8px_#00E5FF]"
                          style="left: {split1 * 100}%;"
                        ></div>
                        <div
                          class="pointer-events-none absolute top-0 bottom-0 w-0.5 bg-accent shadow-[0_0_8px_#00E5FF]"
                          style="left: {split2 * 100}%;"
                        ></div>
                      {/if}
                      <span class="pointer-events-none absolute right-2 bottom-2 flex items-center gap-1 rounded-md bg-ink-0/85 px-1.5 py-0.5 text-[10px] font-semibold text-fg opacity-0 shadow transition-opacity group-hover:opacity-100">
                        <Maximize2 size={11} class="text-accent" />
                        <span>{i18n.locale === 'en' ? 'Zoom' : '放大'}</span>
                      </span>
                    </button>
                  </div>

                  <div class="mt-2.5 grid grid-cols-2 gap-4 rounded-xl bg-ink-0/60 px-3 py-2 text-xs">
                    <div class="flex items-center gap-2">
                      <span class="font-mono text-fg-muted">{i18n.t('char_left_split')}: {(split1 * 100).toFixed(1)}%</span>
                      <input
                        type="range"
                        min="0.2"
                        max="0.48"
                        step="0.005"
                        bind:value={split1}
                        oninput={() => rebuildTurnaroundSlices()}
                        class="flex-1 accent-accent"
                      />
                    </div>
                    <div class="flex items-center gap-2">
                      <span class="font-mono text-fg-muted">{i18n.t('char_right_split')}: {(split2 * 100).toFixed(1)}%</span>
                      <input
                        type="range"
                        min="0.52"
                        max="0.8"
                        step="0.005"
                        bind:value={split2}
                        oninput={() => rebuildTurnaroundSlices()}
                        class="flex-1 accent-accent"
                      />
                    </div>
                  </div>
                </div>

                <!-- 3 Sliced Views -->
                <div class="flex flex-col rounded-2xl border border-line bg-ink-1/90 p-3.5 shadow-lg">
                  <div class="mb-2.5 flex items-center justify-between">
                    <span class="text-xs font-extrabold text-fg">{i18n.t('char_sliced_preview_title')}</span>
                    <button
                      type="button"
                      onclick={handleSaveTurnaroundSlicesToLib}
                      disabled={isSavingSlices || slicedViews.length === 0}
                      class="flex items-center gap-1.5 rounded-xl bg-accent px-3 py-1.5 text-xs font-extrabold text-accent-ink shadow-sm disabled:opacity-40"
                    >
                      {#if isSavingSlices}
                        <Loader2 size={13} class="animate-spin" />
                      {:else}
                        <Save size={13} />
                      {/if}
                      <span>{i18n.t('char_save_slices_btn')}</span>
                    </button>
                  </div>

                  <div class="grid grid-cols-3 gap-3">
                    {#each slicedViews as item (item.key)}
                      {@const viewLabel = getSliceViewLabel(item)}
                      <div class="flex flex-col overflow-hidden rounded-xl border border-line bg-ink-0">
                        <div class="flex items-center justify-between border-b border-line bg-ink-2/60 px-2.5 py-1 text-[11px]">
                          <span class="font-bold text-fg">{viewLabel}</span>
                          <span class="font-mono text-fg-muted">{item.width}×{item.height}</span>
                        </div>
                        <button
                          type="button"
                          onclick={() =>
                            (previewLightbox = {
                              title: viewLabel,
                              dataUrl: item.dataUrl,
                              width: item.width,
                              height: item.height
                            })}
                          class="group relative flex h-36 w-full cursor-zoom-in items-center justify-center p-2 focus:outline-none"
                          style="background-image: linear-gradient(45deg, #1b1e26 25%, transparent 25%), linear-gradient(-45deg, #1b1e26 25%, transparent 25%), linear-gradient(45deg, transparent 75%, #1b1e26 75%), linear-gradient(-45deg, transparent 75%, #1b1e26 75%); background-size: 16px 16px; background-position: 0 0, 0 8px, 8px -8px, -8px 0;"
                        >
                          <img
                            src={item.dataUrl}
                            alt={viewLabel}
                            class="max-h-full max-w-full object-contain"
                          />
                          <span class="pointer-events-none absolute right-2 bottom-2 flex items-center gap-1 rounded-md bg-ink-0/85 px-1.5 py-0.5 text-[10px] font-semibold text-fg opacity-0 shadow transition-opacity group-hover:opacity-100">
                            <ZoomIn size={11} class="text-accent" />
                          </span>
                        </button>
                        <div class="flex items-center justify-end gap-1.5 border-t border-line bg-ink-1 px-2 py-1.5">
                          <button
                            type="button"
                            onclick={() => {
                              spriteCharRefDataUrl = item.dataUrl;
                              spriteCharRefLabel = `${turnaroundPrompt.slice(0, 12) || 'Char'} [${viewLabel}]`;
                              activeModule = 'spritesheet';
                              appStore.toast('ok', `${viewLabel} -> ${i18n.t('char_mod2_title')}`);
                            }}
                            class="rounded-md border border-line bg-ink-2 px-2 py-1 text-[11px] font-semibold text-fg hover:border-accent hover:text-accent"
                          >
                            {i18n.t('char_send_to_sprite')}
                          </button>
                          <button
                            type="button"
                            onclick={() => handleExportSingleView(item)}
                            class="flex items-center gap-1 rounded-md bg-accent/15 px-2 py-1 text-[11px] font-bold text-accent hover:bg-accent hover:text-accent-ink"
                          >
                            <Download size={11} />
                            <span>{i18n.t('char_export_png')}</span>
                          </button>
                        </div>
                      </div>
                    {/each}
                  </div>
                </div>
              </div>
            {:else}
              <div class="flex flex-1 flex-col items-center justify-center rounded-2xl border border-dashed border-line bg-ink-1/40 p-8 text-center">
                <Users size={36} class="mb-2 text-accent" />
                <h3 class="text-sm font-extrabold text-fg">{i18n.t('char_turnaround_empty_title')}</h3>
                <p class="mt-1 max-w-md text-xs text-fg-muted">
                  {i18n.t('char_turnaround_empty_sub')}
                </p>
              </div>
            {/if}
          {:else}
            <!-- Skinning Comparison Stage -->
            <div class="flex min-h-0 flex-1 flex-col rounded-2xl border border-line bg-ink-1/90 p-4 shadow-lg">
              <div class="mb-3 flex items-center justify-between border-b border-line pb-2.5">
                <div class="flex items-center gap-2">
                  <Shirt size={16} class="text-accent" />
                  <span class="text-xs font-extrabold text-fg">
                    {i18n.t('char_skin_stage_title')}
                  </span>
                </div>
                {#if skinResultDataUrl}
                  <div class="flex items-center gap-2">
                    <label class="flex cursor-pointer items-center gap-1.5 text-xs text-fg-muted">
                      <input
                        type="checkbox"
                        bind:checked={skinCompareSideBySide}
                        class="accent-accent"
                      />
                      <span>{i18n.t('char_skin_side_by_side')}</span>
                    </label>
                    <button
                      type="button"
                      onclick={() => {
                        designAnchorDataUrl = skinResultDataUrl;
                        designAnchorLabel = `Skin: ${skinPrompt.slice(0, 12)}`;
                        designAnchorAssetId = skinResultAsset?.id ?? '';
                        turnaroundAssetId = skinResultAsset?.id ?? '';
                        loadTurnaroundFromDataUrl(skinResultDataUrl);
                        designTab = 'turnaround';
                      }}
                      class="rounded-lg border border-line bg-ink-2 px-2.5 py-1 text-xs font-semibold text-fg hover:border-accent"
                    >
                      {i18n.t('char_skin_to_turnaround')}
                    </button>
                    {#if skinResultAsset}
                      <button
                        type="button"
                        onclick={() => appStore.openInStudio(skinResultAsset!)}
                        class="rounded-lg bg-accent px-2.5 py-1 text-xs font-extrabold text-accent-ink"
                      >
                        {i18n.t('asset_send_to_studio')}
                      </button>
                    {/if}
                  </div>
                {/if}
              </div>

              <div class="grid min-h-0 flex-1 {skinCompareSideBySide && skinResultDataUrl ? 'grid-cols-2' : 'grid-cols-1'} gap-4">
                {#if designAnchorDataUrl && (skinCompareSideBySide || !skinResultDataUrl)}
                  <div class="flex flex-col overflow-hidden rounded-xl border border-line bg-ink-0">
                    <div class="border-b border-line bg-ink-2/60 px-3 py-1.5 text-xs font-bold text-fg-muted">
                      {i18n.t('char_skin_orig_header')}
                    </div>
                    <button
                      type="button"
                      onclick={() =>
                        (previewLightbox = {
                          title: i18n.t('char_skin_orig_header'),
                          dataUrl: designAnchorDataUrl
                        })}
                      class="group relative flex flex-1 cursor-zoom-in items-center justify-center p-3 focus:outline-none"
                    >
                      <img
                        src={designAnchorDataUrl}
                        alt="Original Character"
                        class="max-h-[340px] max-w-full rounded object-contain"
                      />
                      <span class="pointer-events-none absolute right-2.5 bottom-2.5 flex items-center gap-1 rounded-md bg-ink-0/85 px-1.5 py-0.5 text-[10px] font-semibold text-fg opacity-0 shadow transition-opacity group-hover:opacity-100">
                        <Maximize2 size={11} class="text-accent" />
                      </span>
                    </button>
                  </div>
                {/if}

                {#if skinResultDataUrl}
                  <div class="flex flex-col overflow-hidden rounded-xl border border-accent/50 bg-ink-0">
                    <div class="border-b border-line bg-accent/10 px-3 py-1.5 text-xs font-extrabold text-accent">
                      {i18n.t('char_skin_new_header')}
                    </div>
                    <button
                      type="button"
                      onclick={() =>
                        (previewLightbox = {
                          title: i18n.t('char_skin_new_header'),
                          dataUrl: skinResultDataUrl,
                          width: skinResultAsset?.width,
                          height: skinResultAsset?.height
                        })}
                      class="group relative flex flex-1 cursor-zoom-in items-center justify-center p-3 focus:outline-none"
                    >
                      <img
                        src={skinResultDataUrl}
                        alt="New Skin Result"
                        class="max-h-[340px] max-w-full rounded object-contain"
                      />
                      <span class="pointer-events-none absolute right-2.5 bottom-2.5 flex items-center gap-1 rounded-md bg-ink-0/85 px-1.5 py-0.5 text-[10px] font-semibold text-fg opacity-0 shadow transition-opacity group-hover:opacity-100">
                        <Maximize2 size={11} class="text-accent" />
                      </span>
                    </button>
                  </div>
                {:else if !designAnchorDataUrl}
                  <div class="flex flex-col items-center justify-center text-center text-xs text-fg-muted">
                    {i18n.t('char_skin_empty_hint')}
                  </div>
                {/if}
              </div>
            </div>
          {/if}
        </div>

        <!-- Right Inspector for Module 1 (Virtual Placeholder, Clean UI) -->
        <aside class="flex w-80 shrink-0 flex-col gap-3 overflow-y-auto border-l border-line bg-ink-1/95 p-3.5">
          {#if designTab === 'turnaround'}
            <div class="flex flex-col gap-3">
              <div class="flex items-center justify-between">
                <span class="text-xs font-extrabold text-fg">{i18n.t('char_turnaround_cfg_title')}</span>
                <div class="flex rounded-lg border border-line bg-ink-0 p-0.5 text-[11px]">
                  <button
                    type="button"
                    onclick={() => (turnaroundLayout = '3view_horiz')}
                    class="rounded-md px-2 py-0.5 font-bold {turnaroundLayout === '3view_horiz'
                      ? 'bg-accent text-accent-ink'
                      : 'text-fg-muted'}"
                  >
                    {i18n.t('char_layout_3view')}
                  </button>
                  <button
                    type="button"
                    onclick={() => (turnaroundLayout = 'single_portrait')}
                    class="rounded-md px-2 py-0.5 font-bold {turnaroundLayout === 'single_portrait'
                      ? 'bg-accent text-accent-ink'
                      : 'text-fg-muted'}"
                  >
                    {i18n.t('char_layout_single')}
                  </button>
                </div>
              </div>

              <div class="flex flex-col gap-1">
                <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_constraint_tags_label')}</span>
                <div class="flex flex-wrap gap-1">
                  {#each TURNAROUND_MODIFIERS as mod (mod.id)}
                    {@const active = activeTurnaroundTags.includes(mod.id)}
                    <button
                      type="button"
                      onclick={() => toggleTurnaroundTag(mod.id)}
                      class="rounded-md border px-2 py-0.5 text-[10px] font-semibold transition-all {active
                        ? 'border-accent bg-accent/15 text-accent'
                        : 'border-line bg-ink-0 text-fg-muted hover:text-fg'}"
                    >
                      {i18n.locale === 'en' ? mod.labelEn : mod.label}
                    </button>
                  {/each}
                </div>
              </div>

              <div class="flex flex-col gap-1">
                <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_turnaround_prompt_label')}</span>
                <textarea
                  rows="5"
                  bind:value={turnaroundPrompt}
                  placeholder={i18n.t('char_turnaround_prompt_ph')}
                  class="w-full resize-y rounded-xl border border-line bg-ink-0 p-2.5 text-xs leading-relaxed text-fg outline-none focus:border-accent"
                ></textarea>
              </div>

              <button
                type="button"
                onclick={handleGenerateTurnaround}
                disabled={isGenerating}
                class="flex w-full items-center justify-center gap-2 rounded-xl bg-accent py-2.5 text-xs font-extrabold text-accent-ink shadow-md hover:brightness-105 disabled:opacity-40"
              >
                {#if isGenerating}
                  <Loader2 size={15} class="animate-spin" />
                  <span>{i18n.t('char_generating_turnaround')}</span>
                {:else}
                  <Sparkles size={15} />
                  <span>{i18n.t('char_generate_turnaround_btn')}</span>
                {/if}
              </button>
            </div>
          {:else}
            <div class="flex flex-col gap-3">
              <span class="text-xs font-extrabold text-fg">{i18n.t('char_skin_cfg_title')}</span>

              <div class="flex flex-col gap-1">
                <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_skin_lock_label')}</span>
                <select
                  bind:value={skinLockMode}
                  class="w-full rounded-lg border border-line bg-ink-0 px-2.5 py-1.5 text-xs font-semibold text-fg outline-none focus:border-accent"
                >
                  <option value="keep_layout">{i18n.t('char_skin_lock_keep')}</option>
                  <option value="new_turnaround">{i18n.t('char_skin_lock_3view')}</option>
                  <option value="new_portrait">{i18n.t('char_skin_lock_single')}</option>
                </select>
              </div>

              <div class="flex flex-col gap-1">
                <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_skin_presets_label')}</span>
                <div class="grid grid-cols-2 gap-1">
                  {#each SKIN_PRESET_THEMES as th (th.label)}
                    <button
                      type="button"
                      onclick={() => (skinPrompt = i18n.locale === 'en' ? th.textEn : th.text)}
                      class="truncate rounded-md border border-line bg-ink-0 px-2 py-1 text-left text-[10px] font-semibold text-fg-muted hover:border-accent hover:text-fg"
                    >
                      {i18n.locale === 'en' ? th.labelEn : th.label}
                    </button>
                  {/each}
                </div>
              </div>

              <div class="flex flex-col gap-1">
                <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_skin_prompt_label')}</span>
                <textarea
                  rows="5"
                  bind:value={skinPrompt}
                  placeholder={i18n.t('char_skin_prompt_ph')}
                  class="w-full resize-y rounded-xl border border-line bg-ink-0 p-2.5 text-xs leading-relaxed text-fg outline-none focus:border-accent"
                ></textarea>
              </div>

              <button
                type="button"
                onclick={handleGenerateSkinVariant}
                disabled={isGenerating || !designAnchorDataUrl}
                class="flex w-full items-center justify-center gap-2 rounded-xl bg-accent py-2.5 text-xs font-extrabold text-accent-ink shadow-md hover:brightness-105 disabled:opacity-40"
              >
                {#if isGenerating}
                  <Loader2 size={15} class="animate-spin" />
                  <span>{i18n.t('char_generating_skin')}</span>
                {:else}
                  <Shirt size={15} />
                  <span>{i18n.t('char_generate_skin_btn')}</span>
                {/if}
              </button>
            </div>
          {/if}
        </aside>
      </div>

    <!-- ====================================================================== -->
    <!-- MODULE 2: Sprite Sheet & Pivot Studio                                  -->
    <!-- ====================================================================== -->
    {:else if activeModule === 'spritesheet'}
      <div class="flex min-h-0 flex-1 overflow-hidden">
        <!-- Center Stage: Live Animation Preview (With Wheel Zoom!) + Raw Grid Slicer -->
        <div class="flex min-w-0 flex-1 flex-col overflow-y-auto p-4">
          {#if spriteSheetDataUrl}
            <div class="grid min-h-0 flex-1 grid-cols-12 gap-4">
              <!-- Left 7 Cols: Live Pivot-Aligned Animation Player + Frame Timeline -->
              <div class="col-span-7 flex flex-col justify-between rounded-2xl border border-line bg-ink-1/90 p-4 shadow-xl">
                <div class="flex flex-wrap items-center justify-between gap-2 border-b border-line pb-2.5">
                  <div class="flex items-center gap-2">
                    <Film size={15} class="text-accent" />
                    <span class="text-xs font-extrabold text-fg">
                      {i18n.t('char_sprite_player_title')}
                    </span>
                    {#if activeDisplayFrame}
                      <span class="rounded bg-accent/15 px-2 py-0.5 font-mono text-[11px] font-bold text-accent">
                        {i18n.t('char_frame_badge')} #{activeDisplayFrame.index + 1}/{spriteFrames.length} · {activeDisplayFrame.width}×{activeDisplayFrame.height}px
                      </span>
                    {/if}
                  </div>

                  <div class="flex flex-wrap items-center gap-2 text-xs">
                    <!-- Zoom Controls in Preview Header -->
                    <div class="flex items-center gap-1 rounded-lg border border-line bg-ink-0 px-1.5 py-0.5">
                      <button
                        type="button"
                        onclick={() => (previewZoom = Math.max(0.4, Number((previewZoom / 1.2).toFixed(2))))}
                        class="text-fg-muted hover:text-accent"
                      >
                        <ZoomOut size={12} />
                      </button>
                      <button
                        type="button"
                        onclick={resetPreviewTransform}
                        class="min-w-[42px] text-center font-mono text-[10px] font-bold text-accent hover:underline"
                      >
                        {Math.round(previewZoom * 100)}%
                      </button>
                      <button
                        type="button"
                        onclick={() => (previewZoom = Math.min(8, Number((previewZoom * 1.2).toFixed(2))))}
                        class="text-fg-muted hover:text-accent"
                      >
                        <ZoomIn size={12} />
                      </button>
                    </div>

                    <label class="flex cursor-pointer items-center gap-1 text-fg-muted">
                      <input type="checkbox" bind:checked={onionSkin} class="accent-accent" />
                      <span>{i18n.t('char_onion_skin')}</span>
                    </label>
                    <label class="flex cursor-pointer items-center gap-1 text-fg-muted">
                      <input type="checkbox" bind:checked={showPivotGuide} class="accent-accent" />
                      <span>{i18n.t('char_pivot_guide')}</span>
                    </label>
                    <label class="flex cursor-pointer items-center gap-1 text-fg-muted">
                      <input type="checkbox" bind:checked={pingPongLoop} class="accent-accent" />
                      <span>{i18n.t('char_pingpong')}</span>
                    </label>
                  </div>
                </div>

                <!-- Main Animation Canvas Stage (Supports Mouse Wheel Zoom & Drag Pan!) -->
                <!-- svelte-ignore a11y_no_static_element_interactions -->
                <div
                  onwheel={handlePreviewWheel}
                  onpointerdown={handlePreviewPointerDown}
                  onpointermove={handlePreviewPointerMove}
                  onpointerup={handlePreviewPointerUp}
                  onpointercancel={handlePreviewPointerUp}
                  ondblclick={resetPreviewTransform}
                  class="relative my-3 flex min-h-[260px] flex-1 cursor-grab items-center justify-center overflow-hidden rounded-xl border border-line active:cursor-grabbing"
                  style={previewBackdrop === 'checker'
                    ? 'background-image: linear-gradient(45deg, #1b1e26 25%, transparent 25%), linear-gradient(-45deg, #1b1e26 25%, transparent 25%), linear-gradient(45deg, transparent 75%, #1b1e26 75%), linear-gradient(-45deg, transparent 75%, #1b1e26 75%); background-size: 20px 20px; background-position: 0 0, 0 10px, 10px -10px, -10px 0; background-color: #12141a;'
                    : previewBackdrop === 'light'
                      ? 'background-color: #f3f4f6;'
                      : 'background-color: #0d0f14;'}
                >
                  {#if activeDisplayFrame}
                    <div
                      class="relative flex h-64 w-64 items-center justify-center transition-transform duration-75"
                      style="transform: translate({previewPanX}px, {previewPanY}px) scale({previewZoom}); transform-origin: center center;"
                    >
                      {#if onionSkin && prevOnionFrame}
                        <img
                          src={prevOnionFrame.dataUrl}
                          alt="Onion Skin"
                          class="pointer-events-none absolute inset-0 h-full w-full object-contain opacity-30 saturate-50"
                          style="image-rendering: {spritePixelClean || spritePreSnappedByGuide || selectedStyle === 'pixel' ? 'pixelated' : 'auto'};"
                        />
                      {/if}

                      <img
                        src={activeDisplayFrame.dataUrl}
                        alt="Current Frame"
                        class="pointer-events-none relative z-10 h-full w-full object-contain"
                        style="image-rendering: {spritePixelClean ? 'pixelated' : 'auto'};"
                      />

                      {#if showPivotGuide}
                        <div
                          class="pointer-events-none absolute right-2 left-2 z-20 border-t border-dashed border-accent/80"
                          style="top: {spriteBaselineRatio * 100}%;"
                        >
                          <span class="absolute -top-4 right-1 rounded bg-ink-0/80 px-1 font-mono text-[9px] font-bold text-accent">
                            GROUND ({Math.round(spriteBaselineRatio * 100)}%)
                          </span>
                        </div>
                        <div
                          class="pointer-events-none absolute top-4 bottom-4 left-1/2 z-20 -translate-x-1/2 border-l border-dashed border-accent/50"
                        ></div>
                      {/if}
                    </div>
                  {/if}

                  <!-- Top-Left Drag Mode Toggle Pill: Pan Canvas vs Drag Frame Character -->
                  <div
                    onpointerdown={(e) => e.stopPropagation()}
                    class="absolute top-2.5 left-2.5 z-30 flex items-center gap-1 rounded-lg border border-line bg-ink-1/90 p-0.5 text-[10px] shadow"
                  >
                    <button
                      type="button"
                      onclick={() => (previewDragMode = 'pan')}
                      class="flex items-center gap-1 rounded-md px-2 py-0.5 font-bold transition-colors {previewDragMode === 'pan'
                        ? 'bg-accent text-accent-ink'
                        : 'text-fg-muted hover:text-fg'}"
                    >
                      <Hand size={10} />
                      <span>{i18n.locale === 'en' ? 'Pan Canvas' : '拖动画布'}</span>
                    </button>
                    <button
                      type="button"
                      onclick={() => (previewDragMode = 'frame')}
                      class="flex items-center gap-1 rounded-md px-2 py-0.5 font-bold transition-colors {previewDragMode === 'frame'
                        ? 'bg-accent text-accent-ink'
                        : 'text-fg-muted hover:text-fg'}"
                    >
                      <Move size={10} />
                      <span>{i18n.locale === 'en' ? 'Drag Frame (Alt)' : '拖动帧角色 (微调偏移)'}</span>
                    </button>
                  </div>

                  <div class="pointer-events-none absolute bottom-2.5 left-2.5 z-30 rounded bg-ink-0/80 px-2 py-0.5 font-mono text-[10px] text-fg-muted">
                    {i18n.locale === 'en'
                      ? 'Arrow keys nudge 1px (Shift 5px) · Alt+Drag moves character'
                      : '方向键微调单帧 1px (Shift 5px) · 按住 Alt 拖拽角色'}
                  </div>

                  {#if previewZoom !== 1 || previewPanX !== 0 || previewPanY !== 0}
                    <button
                      type="button"
                      onclick={resetPreviewTransform}
                      class="absolute bottom-2.5 right-2.5 z-30 flex items-center gap-1 rounded-lg border border-line bg-ink-1/90 px-2 py-1 font-mono text-[10px] font-bold text-fg-muted shadow hover:border-accent hover:text-accent"
                    >
                      <RotateCcw size={10} />
                      <span>{i18n.t('char_reset_view')} ({Math.round(previewZoom * 100)}%)</span>
                    </button>
                  {/if}
                </div>

                <!-- Playback Controls + Frame Timeline -->
                <div class="flex flex-col gap-2">
                  <div class="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-line bg-ink-0/80 px-3 py-2">
                    <div class="flex items-center gap-1.5">
                      <button
                        type="button"
                        onclick={() => {
                          isPlaying = false;
                          currentFrameIdx =
                            (currentFrameIdx - 1 + Math.max(1, enabledFrames.length)) %
                            Math.max(1, enabledFrames.length);
                        }}
                        class="flex h-7 w-7 items-center justify-center rounded-lg border border-line bg-ink-2 text-fg hover:border-accent"
                      >
                        <SkipBack size={13} />
                      </button>
                      <button
                        type="button"
                        onclick={() => (isPlaying = !isPlaying)}
                        class="flex h-7 w-8 items-center justify-center rounded-lg bg-accent text-accent-ink shadow-sm"
                      >
                        {#if isPlaying}
                          <Pause size={14} />
                        {:else}
                          <Play size={14} />
                        {/if}
                      </button>
                      <button
                        type="button"
                        onclick={() => {
                          isPlaying = false;
                          currentFrameIdx =
                            (currentFrameIdx + 1) % Math.max(1, enabledFrames.length);
                        }}
                        class="flex h-7 w-7 items-center justify-center rounded-lg border border-line bg-ink-2 text-fg hover:border-accent"
                      >
                        <SkipForward size={13} />
                      </button>
                    </div>

                    <div class="flex flex-1 items-center gap-2 text-xs">
                      <span class="font-mono text-[11px] text-fg-muted">{i18n.t('char_fps_label')}</span>
                      <input
                        type="range"
                        min="2"
                        max="24"
                        step="1"
                        bind:value={fps}
                        class="flex-1 accent-accent"
                      />
                      <span class="w-12 font-mono text-xs font-bold text-accent">{fps} FPS</span>
                    </div>
                  </div>

                  {#if activeDisplayFrame}
                    {@const curTweak = frameTweaks[activeDisplayFrame.index]}
                    {@const expR = curTweak?.expandRight ?? 0}
                    {@const expL = curTweak?.expandLeft ?? 0}
                    {@const expT = curTweak?.expandTop ?? 0}
                    {@const expB = curTweak?.expandBottom ?? 0}
                    {@const curDx = curTweak?.dx ?? 0}
                    {@const curDy = curTweak?.dy ?? 0}
                    <div class="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-ink-0/60 px-2.5 py-1.5 text-xs">
                      <div class="flex items-center gap-2">
                        <span class="rounded bg-accent/20 px-2 py-0.5 font-mono text-[11px] font-bold text-accent">
                          {i18n.t('char_calib_frame')} #{activeDisplayFrame.index + 1}
                        </span>
                        <!-- Position Shift -->
                        <div class="flex items-center gap-1 border-l border-line/60 pl-2">
                          <span class="text-[11px] text-fg-muted">{i18n.t('char_nudge_pos')}:</span>
                          <button
                            type="button"
                            title="Left 2px"
                            onclick={() => nudgeCurrentFrame(-2, 0)}
                            class="flex h-5 w-5 items-center justify-center rounded border border-line bg-ink-2 font-mono text-[10px] font-bold hover:border-accent"
                          >
                            ←
                          </button>
                          <button
                            type="button"
                            title="Right 2px"
                            onclick={() => nudgeCurrentFrame(2, 0)}
                            class="flex h-5 w-5 items-center justify-center rounded border border-line bg-ink-2 font-mono text-[10px] font-bold hover:border-accent"
                          >
                            →
                          </button>
                          <button
                            type="button"
                            title="Up 2px"
                            onclick={() => nudgeCurrentFrame(0, -2)}
                            class="flex h-5 w-5 items-center justify-center rounded border border-line bg-ink-2 font-mono text-[10px] font-bold hover:border-accent"
                          >
                            ↑
                          </button>
                          <button
                            type="button"
                            title="Down 2px"
                            onclick={() => nudgeCurrentFrame(0, 2)}
                            class="flex h-5 w-5 items-center justify-center rounded border border-line bg-ink-2 font-mono text-[10px] font-bold hover:border-accent"
                          >
                            ↓
                          </button>
                          {#if curDx !== 0 || curDy !== 0}
                            <button
                              type="button"
                              title="Reset Position"
                              onclick={() => resetCurrentFramePos()}
                              class="ml-0.5 rounded px-1 py-0.5 font-mono text-[10px] text-accent hover:bg-ink-2"
                            >
                              ({curDx > 0 ? `+${curDx}` : curDx}, {curDy > 0 ? `+${curDy}` : curDy}) ⟲
                            </button>
                          {/if}
                        </div>
                      </div>

                      <!-- Crop Boundary Expansion (Recover slash / exclude debris) -->
                      <div class="flex items-center gap-1.5">
                        <span class="text-[11px] font-medium text-accent" title={i18n.t('char_nudge_crop')}>
                          {i18n.t('char_nudge_crop')}:
                        </span>
                        
                        <!-- Right Expand (Primary for sword slash) -->
                        <div class="flex items-center rounded border border-line bg-ink-2/80 px-1 py-0.5" title={i18n.t('char_crop_right')}>
                          <span class="mr-1 font-mono text-[10px] font-bold text-fg-muted">R</span>
                          <button
                            type="button"
                            onclick={() => adjustCurrentFrameCrop('right', -10)}
                            class="rounded px-1 text-[10px] font-mono hover:bg-ink-1"
                          >
                            -10
                          </button>
                          <button
                            type="button"
                            onclick={() => adjustCurrentFrameCrop('right', 10)}
                            class="rounded bg-accent/20 px-1 font-mono text-[10px] font-bold text-accent hover:bg-accent/30"
                          >
                            +10
                          </button>
                          {#if expR !== 0}
                            <span class="ml-1 font-mono text-[10px] font-bold text-accent">
                              {expR > 0 ? `+${expR}` : expR}
                            </span>
                          {/if}
                        </div>

                        <!-- Left Expand / Shrink (Exclude stray fragments or recover left slash) -->
                        <div class="flex items-center rounded border border-line bg-ink-2/80 px-1 py-0.5" title={i18n.t('char_crop_left')}>
                          <span class="mr-1 font-mono text-[10px] font-bold text-fg-muted">L</span>
                          <button
                            type="button"
                            onclick={() => adjustCurrentFrameCrop('left', -10)}
                            class="rounded px-1 text-[10px] font-mono hover:bg-ink-1"
                          >
                            -10
                          </button>
                          <button
                            type="button"
                            onclick={() => adjustCurrentFrameCrop('left', 10)}
                            class="rounded px-1 text-[10px] font-mono hover:bg-ink-1"
                          >
                            +10
                          </button>
                          {#if expL !== 0}
                            <span class="ml-1 font-mono text-[10px] font-bold text-accent">
                              {expL > 0 ? `+${expL}` : expL}
                            </span>
                          {/if}
                        </div>

                        <!-- Top & Bottom -->
                        <div class="flex items-center rounded border border-line bg-ink-2/80 px-1 py-0.5">
                          <button
                            type="button"
                            title="{i18n.t('char_crop_top')} +10px"
                            onclick={() => adjustCurrentFrameCrop('top', 10)}
                            class="rounded px-1 font-mono text-[10px] hover:bg-ink-1"
                          >
                            T+10
                          </button>
                          <button
                            type="button"
                            title="{i18n.t('char_crop_bot')} +10px"
                            onclick={() => adjustCurrentFrameCrop('bottom', 10)}
                            class="rounded px-1 font-mono text-[10px] hover:bg-ink-1"
                          >
                            B+10
                          </button>
                          {#if expT !== 0 || expB !== 0}
                            <span class="ml-1 font-mono text-[10px] font-bold text-accent">
                              T:{expT > 0 ? `+${expT}` : expT} B:{expB > 0 ? `+${expB}` : expB}
                            </span>
                          {/if}
                        </div>

                        {#if expR !== 0 || expL !== 0 || expT !== 0 || expB !== 0}
                          <button
                            type="button"
                            title={i18n.t('char_crop_reset')}
                            onclick={() => resetCurrentFrameCrop()}
                            class="rounded bg-accent/15 px-1.5 py-0.5 font-mono text-[10px] font-bold text-accent hover:bg-accent/25"
                          >
                            {i18n.t('char_crop_reset')}
                          </button>
                        {/if}
                      </div>
                    </div>
                  {/if}

                  <div
                    class="filmstrip-scroll flex items-center gap-2 overflow-x-auto pt-1 pb-1"
                    onwheel={(e) => {
                      if (e.deltaY !== 0) {
                        e.preventDefault();
                        e.currentTarget.scrollLeft += e.deltaY;
                      }
                    }}
                  >
                    {#each spriteFrames as frame (frame.index)}
                      {@const isFrameEnabled = frameTweaks[frame.index]?.enabled ?? true}
                      {@const isCurrent = activeDisplayFrame?.index === frame.index}
                      <div
                        class="group relative flex h-20 w-20 shrink-0 flex-col items-center justify-center rounded-xl border p-1 transition-all {isCurrent
                          ? 'border-accent bg-accent/15 ring-2 ring-accent/40'
                          : isFrameEnabled
                            ? 'border-line bg-ink-0 hover:border-fg-muted'
                            : 'border-line/40 bg-ink-0/30 opacity-40'}"
                      >
                        <button
                          type="button"
                          onclick={() => {
                            isPlaying = false;
                            const enabledIdx = enabledFrames.findIndex(
                              (f) => f.index === frame.index
                            );
                            if (enabledIdx >= 0) currentFrameIdx = enabledIdx;
                          }}
                          class="flex h-full w-full items-center justify-center"
                        >
                          <img
                            src={frame.dataUrl}
                            alt="Frame #{frame.index + 1}"
                            class="max-h-14 max-w-14 object-contain"
                            style="image-rendering: {spritePixelClean || spritePreSnappedByGuide || selectedStyle === 'pixel' ? 'pixelated' : 'auto'};"
                          />
                        </button>
                        <span class="pointer-events-none absolute top-1 left-1.5 font-mono text-[10px] font-bold text-fg-muted">
                          #{frame.index + 1}
                        </span>
                        <button
                          type="button"
                          onclick={() => toggleFrameEnabled(frame.index)}
                          class="absolute top-1 right-1 rounded px-1 font-mono text-[9px] font-bold {isFrameEnabled
                            ? 'bg-ok/20 text-ok'
                            : 'bg-err/25 text-err'}"
                        >
                          {isFrameEnabled ? 'ON' : 'OFF'}
                        </button>
                      </div>
                    {/each}
                  </div>
                </div>
              </div>

              <!-- Right 5 Cols: Raw Sheet Overview + Anti-Clip Status + Export -->
              <div class="col-span-5 flex flex-col justify-between rounded-2xl border border-line bg-ink-1/90 p-4 shadow-xl">
                <div class="flex items-center justify-between border-b border-line pb-2.5 text-xs">
                  <span class="font-extrabold text-fg">
                    {i18n.t('char_raw_sheet_title')} ({sheetRows} × {sheetCols})
                  </span>
                  <input
                    bind:this={sheetFileInputEl}
                    type="file"
                    accept="image/*"
                    class="hidden"
                    onchange={(e) => {
                      const f = (e.currentTarget as HTMLInputElement).files?.[0];
                      if (f) {
                        const rd = new FileReader();
                        rd.onload = () => loadSpriteSheetFromDataUrl(String(rd.result || ''));
                        rd.readAsDataURL(f);
                      }
                      (e.currentTarget as HTMLInputElement).value = '';
                    }}
                  />
                  <button
                    type="button"
                    onclick={() => sheetFileInputEl?.click()}
                    class="flex items-center gap-1 text-accent hover:underline"
                  >
                    <Upload size={12} />
                    <span>{i18n.t('char_import_sheet_btn')}</span>
                  </button>
                </div>

                <div class="relative my-3 flex flex-1 items-center justify-center overflow-hidden rounded-xl border border-line bg-ink-0 p-2">
                  <div class="relative inline-block max-h-[280px]">
                    <img
                      src={spriteSheetDataUrl}
                      alt="Raw Sprite Sheet"
                      class="max-h-[280px] w-auto object-contain"
                    />
                    <div
                      class="absolute inset-0 grid border border-accent/60"
                      style="grid-template-rows: repeat({sheetRows}, minmax(0, 1fr)); grid-template-columns: repeat({sheetCols}, minmax(0, 1fr));"
                    >
                      {#each Array.from({ length: sheetRows * sheetCols }) as _, idx (idx)}
                        {@const isCur = activeDisplayFrame?.index === idx}
                        {@const tw = frameTweaks[idx]}
                        {@const hasExp = (tw?.expandLeft ?? 0) !== 0 || (tw?.expandRight ?? 0) !== 0 || (tw?.expandTop ?? 0) !== 0 || (tw?.expandBottom ?? 0) !== 0}
                        <button
                          type="button"
                          onclick={() => {
                            isPlaying = false;
                            const enIdx = enabledFrames.findIndex((f) => f.index === idx);
                            if (enIdx >= 0) currentFrameIdx = enIdx;
                          }}
                          class="group relative flex flex-col justify-between border p-1 text-left transition-all cursor-pointer {isCur
                            ? 'border-accent bg-accent/20 ring-2 ring-accent'
                            : 'border-dashed border-accent/40 hover:bg-accent/10'}"
                        >
                          <div class="pointer-events-none flex w-full items-center justify-between">
                            <span class="rounded bg-ink-0/80 px-1 font-mono text-[9px] font-bold {isCur ? 'text-accent' : 'text-fg-muted'}">
                              #{idx + 1}
                            </span>
                            {#if hasExp}
                              <span class="rounded bg-accent px-1 font-mono text-[8px] font-bold text-ink-0">
                                {tw?.expandRight ? `+${tw.expandRight}R` : 'EXP'}
                              </span>
                            {/if}
                          </div>
                        </button>
                      {/each}
                    </div>
                  </div>
                </div>

                <!-- Anti-Clipping & Slicing Controls Card -->
                <div class="mb-3 flex flex-col gap-1.5 rounded-xl border border-accent/30 bg-ink-0/75 p-2.5 text-xs">
                  <div class="flex items-center justify-between">
                    <span class="flex items-center gap-1 text-[11px] font-extrabold text-accent">
                      <ShieldCheck size={13} />
                      <span>{i18n.t('char_anticlip_title')}</span>
                    </span>
                  </div>
                  <label class="flex cursor-pointer items-center gap-2 text-[11px] text-fg">
                    <input
                      type="checkbox"
                      bind:checked={spriteSmartIsland}
                      onchange={() => rebuildSpriteFrames()}
                      class="accent-accent"
                    />
                    <span>{i18n.t('char_smart_island_label')}</span>
                  </label>
                  <label class="flex cursor-pointer items-center gap-2 text-[11px] text-fg">
                    <input
                      type="checkbox"
                      bind:checked={spritePreventClip}
                      onchange={() => rebuildSpriteFrames()}
                      class="accent-accent"
                    />
                    <span>{i18n.t('char_prevent_clip_label')}</span>
                  </label>
                  <div class="grid grid-cols-2 gap-2 pt-0.5">
                    <label class="flex cursor-pointer items-center gap-1.5 text-[11px] text-fg-muted">
                      <input
                        type="checkbox"
                        bind:checked={spriteRemoveBg}
                        onchange={() => rebuildSpriteFrames()}
                        class="accent-accent"
                      />
                      <span>{i18n.t('char_remove_bg_label')}</span>
                    </label>
                    <label class="flex cursor-pointer items-center gap-1.5 text-[11px] text-fg-muted">
                      <input
                        type="checkbox"
                        bind:checked={spriteAlignPivot}
                        onchange={() => rebuildSpriteFrames()}
                        class="accent-accent"
                      />
                      <span>{i18n.t('char_align_pivot_label')}</span>
                    </label>
                  </div>
                  {#if spriteAlignPivot}
                    <label
                      class="flex cursor-pointer items-center gap-1.5 pt-0.5 text-[10px] text-fg-muted"
                      title="默认不勾选（引擎导入模式：所有帧锁定在角色原点，交由 Unity/Godot Rigidbody2D 控制高度）；仅静态展示抛物线时勾选"
                    >
                      <input
                        type="checkbox"
                        bind:checked={spritePreserveArc}
                        onchange={() => rebuildSpriteFrames()}
                        class="accent-accent"
                      />
                      <span>
                        {i18n.locale === 'en'
                          ? 'Preserve in-canvas jump height (Showcase only; keep OFF for Unity/Godot)'
                          : '保留画布内跳跃高度差 (展示模式 · 导入Unity/Godot引擎请勿勾选)'}
                      </span>
                    </label>
                  {/if}
                  <div class="flex items-center gap-2 pt-1 text-[11px]">
                    <span class="text-fg-muted">{i18n.t('char_ground_line_label')}</span>
                    <input
                      type="range"
                      min="0.68"
                      max="0.95"
                      step="0.01"
                      bind:value={spriteBaselineRatio}
                      oninput={() => rebuildSpriteFrames()}
                      class="flex-1 accent-accent"
                    />
                    <span class="font-mono font-bold text-accent">
                      {Math.round(spriteBaselineRatio * 100)}%
                    </span>
                  </div>
                </div>

                <!-- Export Buttons -->
                <div class="flex flex-col gap-2">
                  <div class="flex gap-2">
                    <button
                      type="button"
                      onclick={handleExportAlignedSpriteSheet}
                      disabled={enabledFrames.length === 0}
                      class="flex flex-1 items-center justify-center gap-1.5 rounded-xl bg-accent py-2 text-xs font-extrabold text-accent-ink shadow-sm hover:brightness-105 disabled:opacity-40"
                    >
                      <Download size={14} />
                      <span>{i18n.t('char_export_sheet_btn')}</span>
                    </button>
                    <button
                      type="button"
                      onclick={handleSaveAlignedSheetToLibrary}
                      disabled={enabledFrames.length === 0}
                      class="flex items-center gap-1 rounded-xl border border-line bg-ink-2 px-3 py-2 text-xs font-bold text-fg hover:border-accent"
                    >
                      <Save size={13} />
                      <span>{i18n.t('char_save_lib_short')}</span>
                    </button>
                  </div>
                  <div class="flex gap-2">
                    <button
                      type="button"
                      onclick={handleExportCurrentFrame}
                      disabled={!activeDisplayFrame}
                      class="flex flex-1 items-center justify-center gap-1 rounded-lg border border-line bg-ink-2 py-1.5 text-[11px] font-semibold text-fg hover:border-accent"
                    >
                      <Download size={12} />
                      <span>{i18n.t('char_export_frame_btn')}</span>
                    </button>
                    <button
                      type="button"
                      onclick={async () => {
                        if (enabledFrames.length === 0) return;
                        const sheetCv = composeAlignedSpriteSheet(enabledFrames, sheetCols);
                        const durl = sheetCv.toDataURL('image/png');
                        const targetProj =
                          charProjectFilter === '_all'
                            ? appStore.settings?.activeProject || ''
                            : charProjectFilter;
                        const saved = await api.saveStudioAsset(
                          durl,
                          targetProj,
                          'sprite_sheet',
                          `SpriteSheet [${quickPoseActionId !== 'none' ? quickPoseActionId : 'custom'} ${enabledFrames.length}F]`
                        );
                        appStore.notifyAssetsChanged();
                        appStore.openInStudio(saved);
                      }}
                      class="flex flex-1 items-center justify-center gap-1 rounded-lg border border-line bg-ink-2 py-1.5 text-[11px] font-semibold text-fg hover:border-accent"
                    >
                      <Sliders size={12} />
                      <span>{i18n.t('char_sheet_to_studio_btn')}</span>
                    </button>
                  </div>
                </div>
              </div>
            </div>
          {:else}
            <div class="flex flex-1 flex-col items-center justify-center rounded-2xl border border-dashed border-line bg-ink-1/40 p-8 text-center">
              <Film size={36} class="mb-2 text-accent" />
              <h3 class="text-sm font-extrabold text-fg">{i18n.t('char_sprite_empty_title')}</h3>
              <p class="mt-1 max-w-md text-xs text-fg-muted">
                {i18n.t('char_sprite_empty_sub')}
              </p>
            </div>
          {/if}
        </div>

        <!-- Right Inspector for Module 2: Clean Action Preset Dropdown (Default first) + Virtual Placeholder Prompt -->
        <aside class="flex w-80 shrink-0 flex-col gap-3 overflow-y-auto border-l border-line bg-ink-1/95 p-3.5">
          <div class="flex items-center justify-between">
            <span class="text-xs font-extrabold text-fg">{i18n.t('char_sprite_cfg_title')}</span>
            <span class="rounded bg-ok/15 px-1.5 py-0.5 font-mono text-[9px] font-bold text-ok">
              {i18n.t('char_anticlip_badge')}
            </span>
          </div>

          <!-- Dedicated Slot 1: Character Reference Image for Sprite Sheet Generation -->
          <div class="flex flex-col gap-1.5 rounded-xl border border-line bg-ink-0/70 p-2.5">
            <div class="flex items-center justify-between text-[11px]">
              <span class="font-bold text-fg">{i18n.t('char_sprite_ref_slot')}</span>
              <input
                bind:this={spriteCharRefInputEl}
                type="file"
                accept="image/*"
                class="hidden"
                onchange={(e) => {
                  const f = (e.currentTarget as HTMLInputElement).files?.[0];
                  if (f) {
                    const rd = new FileReader();
                    rd.onload = () => {
                      spriteCharRefDataUrl = String(rd.result || '');
                      spriteCharRefLabel = f.name.replace(/\.[^.]+$/, '');
                      spriteCharRefAssetId = '';
                    };
                    rd.readAsDataURL(f);
                  }
                  (e.currentTarget as HTMLInputElement).value = '';
                }}
              />
              <div class="flex items-center gap-2">
                <button
                  type="button"
                  onclick={() => (showCharRefPicker = !showCharRefPicker)}
                  class="font-semibold text-accent hover:underline"
                >
                  {i18n.locale === 'en' ? 'From Library' : '从图库选择'}
                </button>
                <button
                  type="button"
                  onclick={() => spriteCharRefInputEl?.click()}
                  class="font-semibold text-accent hover:underline"
                >
                  {spriteCharRefDataUrl ? i18n.t('char_change_ref') : i18n.t('char_upload_portrait')}
                </button>
              </div>
            </div>

            {#if showCharRefPicker && galleryAssets.length > 0}
              <div class="grid max-h-28 grid-cols-5 gap-1.5 overflow-y-auto rounded-lg border border-line bg-ink-1 p-1.5">
                {#each galleryAssets.slice(0, 25) as item (item.id)}
                  <button
                    type="button"
                    title={item.prompt || item.id}
                    onclick={() => {
                      setSpriteCharRefFromAsset(item, true);
                      showCharRefPicker = false;
                    }}
                    class="h-10 w-10 overflow-hidden rounded border border-line bg-ink-0 p-0.5 hover:border-accent"
                  >
                    <img
                      src={assetUrl(item.filePath)}
                      alt={item.prompt}
                      class="h-full w-full object-contain"
                    />
                  </button>
                {/each}
              </div>
            {/if}

            {#if spriteCharRefDataUrl}
              <div class="flex items-center justify-between gap-2 rounded-lg border border-accent/40 bg-accent/10 px-2 py-1.5">
                <div class="flex min-w-0 items-center gap-2">
                  <img
                    src={spriteCharRefDataUrl}
                    alt="Sprite Character Ref"
                    class="h-9 w-9 shrink-0 rounded border border-line bg-ink-0 object-contain"
                  />
                  <div class="flex min-w-0 flex-col">
                    <span class="truncate text-[11px] font-bold text-accent">
                      {spriteCharRefLabel || 'Locked'}
                    </span>
                    <span class="text-[10px] text-fg-muted">{i18n.t('char_ref_locked_sub')}</span>
                  </div>
                </div>
                <button
                  type="button"
                  onclick={() => {
                    spriteCharRefDataUrl = '';
                    spriteCharRefLabel = '';
                    spriteCharRefAssetId = '';
                  }}
                  class="text-fg-muted hover:text-err"
                >
                  <X size={13} />
                </button>
              </div>
            {:else}
              <div class="text-[10px] text-fg-dim">
                {i18n.t('char_ref_empty_hint')}
              </div>
            {/if}
          </div>

          <!-- Dedicated Slot 2: Unified 3D Action & Pose Reference Selector -->
          <div class="flex flex-col gap-2 rounded-xl border border-line bg-ink-0/70 p-2.5">
            <div class="flex items-center justify-between text-[11px]">
              <span class="flex items-center gap-1 font-bold text-fg">
                <Move3d size={12} class="text-accent" />
                <span>{i18n.locale === 'en' ? '3D Action Reference' : '3D 动作参考引导'}</span>
              </span>
              <div class="flex items-center gap-2">
                <button
                  type="button"
                  onclick={() => (showPoseRefPicker = !showPoseRefPicker)}
                  class="text-[10px] font-semibold text-fg-muted hover:text-accent"
                >
                  {i18n.locale === 'en' ? 'Pick Asset' : '选图库'}
                </button>
                <button
                  type="button"
                  onclick={() => (activeModule = 'pose3d')}
                  class="font-bold text-accent hover:underline"
                >
                  {i18n.locale === 'en' ? '3D Studio (MOD-04)' : '去 3D 工坊编辑 (MOD-04)'}
                </button>
              </div>
            </div>

            {#if showPoseRefPicker && galleryAssets.length > 0}
              <div class="grid max-h-28 grid-cols-5 gap-1.5 overflow-y-auto rounded-lg border border-line bg-ink-1 p-1.5">
                {#each galleryAssets.slice(0, 25) as item (item.id)}
                  <button
                    type="button"
                    title={item.prompt || item.id}
                    onclick={async () => {
                      spritePoseRefDataUrl = await api.readImageDataUrl(item.filePath);
                      spritePoseRefLabel = item.prompt || item.id;
                      spritePoseRefIsManual = true;
                      showPoseRefPicker = false;
                    }}
                    class="h-10 w-10 overflow-hidden rounded border border-line bg-ink-0 p-0.5 hover:border-accent"
                  >
                    <img
                      src={assetUrl(item.filePath)}
                      alt={item.prompt}
                      class="h-full w-full object-contain"
                    />
                  </button>
                {/each}
              </div>
            {/if}

            <!-- Unified 3D Action + Camera Preset Controls -->
            <div class="flex flex-col gap-1.5 text-[11px]">
              <select
                bind:value={quickPoseActionId}
                onchange={() => {
                  spritePoseRefIsManual = false;
                  if (quickPoseActionId === 'none') {
                    spritePoseRefDataUrl = '';
                    spritePoseRefLabel = '';
                  }
                }}
                class="w-full rounded-lg border border-line bg-ink-0 px-2 py-1.5 text-[11px] font-semibold text-fg outline-none focus:border-accent"
              >
                <option value="none">
                  {i18n.locale === 'en'
                    ? 'Free Motion (Prompt Only)'
                    : '自由动作 (仅靠提示词生成)'}
                </option>
                {#each allPoseClips as clip (clip.id)}
                  <option value={clip.id}>
                    {!clip.builtin ? '★ ' : ''}{i18n.locale === 'en' ? clip.nameEn || clip.name : clip.name}
                  </option>
                {/each}
              </select>

              <div class="flex items-center gap-1.5">
                <select
                  bind:value={quickPoseCameraId}
                  onchange={() => {
                    spritePoseRefIsManual = false;
                  }}
                  class="min-w-0 flex-1 rounded-lg border border-line bg-ink-0 px-2 py-1 text-[11px] font-semibold text-fg outline-none focus:border-accent"
                >
                  <option value="follow_clip">
                    {i18n.locale === 'en' ? 'Follow Action Cam' : '遵循动作视角'}
                  </option>
                  <option value="side_2d">
                    {i18n.locale === 'en' ? '2D Side (Right)' : '2D横版 (朝右)'}
                  </option>
                  <option value="side_2d_left">
                    {i18n.locale === 'en' ? '2D Side (Left)' : '2D横版 (朝左)'}
                  </option>
                  <option value="hd2d_45">
                    {i18n.locale === 'en' ? 'HD-2D 45°' : 'HD-2D 斜45°'}
                  </option>
                  <option value="topdown_34">
                    {i18n.locale === 'en' ? '3/4 Top-Down' : '3/4 俯视'}
                  </option>
                </select>
                <button
                  type="button"
                  onclick={generateQuick3DPoseRef}
                  disabled={quickPoseActionId === 'none'}
                  class="shrink-0 rounded-lg bg-accent/15 px-2.5 py-1 text-[10px] font-extrabold text-accent hover:bg-accent hover:text-accent-ink disabled:cursor-not-allowed disabled:opacity-40"
                >
                  {i18n.locale === 'en' ? 'Preview 3D Ref' : '预览 3D 参考图'}
                </button>
              </div>

              <label class="flex cursor-pointer items-center gap-1.5 pt-0.5 text-[10px] text-fg-muted">
                <input type="checkbox" bind:checked={autoCapture3DPose} class="accent-accent" />
                <span>
                  {i18n.locale === 'en'
                    ? 'Auto-capture 3D sequence ref on generate'
                    : '生图时自动拍取 3D 序列参考图'}
                </span>
              </label>
            </div>

            {#if spritePoseRefDataUrl}
              <div class="flex items-center justify-between gap-2 rounded-lg border border-accent/40 bg-accent/10 px-2 py-1.5">
                <div class="flex min-w-0 items-center gap-2">
                  <button
                    type="button"
                    onclick={() =>
                      (previewLightbox = {
                        title: spritePoseRefLabel || '3D Pose Grid',
                        dataUrl: spritePoseRefDataUrl
                      })}
                    class="shrink-0 cursor-zoom-in rounded border border-line bg-white p-0.5 hover:border-accent"
                  >
                    <img
                      src={spritePoseRefDataUrl}
                      alt="3D Pose Ref"
                      class="h-9 w-12 object-contain"
                    />
                  </button>
                  <div class="flex min-w-0 flex-col">
                    <span class="truncate text-[11px] font-bold text-accent">
                      {spritePoseRefLabel || '3D Pose Grid'}
                    </span>
                    <span class="text-[10px] text-fg-muted">
                      {i18n.locale === 'en' ? 'Guides frame-by-frame pose' : '引导逐帧骨骼姿态与透视'}
                    </span>
                  </div>
                </div>
                <button
                  type="button"
                  onclick={() => {
                    spritePoseRefDataUrl = '';
                    spritePoseRefLabel = '';
                    spritePoseRefIsManual = false;
                  }}
                  class="text-fg-muted hover:text-err"
                >
                  <X size={13} />
                </button>
              </div>
            {/if}
          </div>

          <div class="flex flex-col gap-1 text-xs">
            <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_grid_spec_label')}</span>
            <select
              value={gridPreset}
              onchange={(e) => handleGridPresetChange((e.currentTarget as HTMLSelectElement).value)}
              class="w-full rounded-lg border border-line bg-ink-0 px-2.5 py-1.5 text-xs font-semibold text-fg outline-none focus:border-accent"
            >
              <option value="2x4">2 × 4 (8 Frames)</option>
              <option value="2x3">2 × 3 (6 Frames)</option>
              <option value="2x2">2 × 2 (4 Frames)</option>
              <option value="1x4">1 × 4 (4 Frames Row)</option>
              <option value="1x6">1 × 6 (6 Frames Row)</option>
              <option value="3x3">3 × 3 (9 Frames)</option>
            </select>
          </div>

          <div class="grid grid-cols-2 gap-2 text-xs">
            <div class="flex items-center justify-between rounded-lg border border-line bg-ink-0 px-2.5 py-1">
              <span class="text-[11px] text-fg-muted">{i18n.t('char_rows_label')}</span>
              <input
                type="number"
                min="1"
                max="6"
                bind:value={sheetRows}
                onchange={() => rebuildSpriteFrames()}
                class="w-12 bg-transparent text-right font-mono text-xs font-bold text-fg outline-none"
              />
            </div>
            <div class="flex items-center justify-between rounded-lg border border-line bg-ink-0 px-2.5 py-1">
              <span class="text-[11px] text-fg-muted">{i18n.t('char_cols_label')}</span>
              <input
                type="number"
                min="1"
                max="8"
                bind:value={sheetCols}
                onchange={() => rebuildSpriteFrames()}
                class="w-12 bg-transparent text-right font-mono text-xs font-bold text-fg outline-none"
              />
            </div>
          </div>

          <!-- Clean Prompt Textarea with Virtual Placeholder (Disappears on typing!) -->
          <div class="flex flex-col gap-1">
            <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_sprite_prompt_label')}</span>
            <textarea
              rows="5"
              bind:value={spriteExtraPrompt}
              placeholder={i18n.locale === 'en'
                ? 'Describe character & sequential motion (or supplement outfit/weapon details when using a 3D action ref)...'
                : '输入角色与连续动作描述（如已选 3D 动作模板，可仅补充角色造型/武器细节，例如：身穿黑红铠甲的武士挥舞火焰太刀）...'}
              class="w-full resize-y rounded-xl border border-line bg-ink-0 p-2.5 text-xs leading-relaxed text-fg outline-none focus:border-accent"
            ></textarea>
          </div>

          <!-- Generation-Time Grid Guide Option (Pixel Checkerboard in Pixel Mode, Safe Box Guide otherwise) -->
          {#if selectedStyle === 'pixel' || spritePixelClean}
            <div class="flex flex-col gap-1.5 rounded-xl border border-accent/35 bg-accent/5 p-2.5 text-[11px]">
              <div class="flex items-center justify-between gap-2">
                <span class="font-bold text-accent">
                  {i18n.locale === 'en' ? 'Pixel Checkerboard Guide' : '像素棋盘分格画布'}
                </span>
                <div class="flex items-center gap-1">
                  {#each [0, 32, 48, 64] as pf (pf)}
                    <button
                      type="button"
                      onclick={() => (spritePixelGridPerFrame = pf as 0 | 32 | 48 | 64)}
                      class="rounded border px-1.5 py-0.5 font-mono text-[10px] font-semibold transition-all {spritePixelGridPerFrame ===
                      pf
                        ? 'border-accent bg-accent text-accent-ink'
                        : 'border-line bg-ink-2/70 text-fg-muted hover:text-fg'}"
                    >
                      {pf === 0 ? i18n.t('pixel_guide_off') : `${pf}px`}
                    </button>
                  {/each}
                </div>
              </div>

              {#if spritePixelGridPerFrame > 0}
                <div class="flex flex-wrap items-center justify-between gap-1.5 pt-0.5">
                  <div class="flex items-center gap-1">
                    <button
                      type="button"
                      onclick={() => {
                        spritePixelGridStyle = 'chroma';
                        spritePixelAutoCutout = true;
                      }}
                      class="rounded border px-1.5 py-0.5 text-[10px] font-medium transition-all {spritePixelGridStyle ===
                      'chroma'
                        ? 'border-ok/60 bg-ok/15 text-ok font-semibold'
                        : 'border-line bg-ink-2/60 text-fg-muted hover:text-fg'}"
                    >
                      {i18n.t('pixel_guide_chroma')}
                    </button>
                    <button
                      type="button"
                      onclick={() => (spritePixelGridStyle = 'neutral')}
                      class="rounded border px-1.5 py-0.5 text-[10px] font-medium transition-all {spritePixelGridStyle ===
                      'neutral'
                        ? 'border-accent/60 bg-accent/15 text-accent font-semibold'
                        : 'border-line bg-ink-2/60 text-fg-muted hover:text-fg'}"
                    >
                      {i18n.t('pixel_guide_neutral')}
                    </button>
                  </div>
                  <label class="flex cursor-pointer items-center gap-1 text-[10px] text-fg-muted hover:text-fg">
                    <input type="checkbox" bind:checked={spritePixelAutoCutout} class="accent-accent" />
                    <span>{i18n.t('pixel_guide_cutout')}</span>
                  </label>
                </div>
              {/if}
            </div>
          {/if}

          {#if !((selectedStyle === 'pixel' || spritePixelClean) && spritePixelGridPerFrame > 0)}
            <label class="flex cursor-pointer items-center gap-2 rounded-lg border border-line bg-ink-0/60 px-2.5 py-1.5 text-[11px] text-fg">
              <input type="checkbox" bind:checked={injectSafeGridGuide} class="accent-accent" />
              <span>{i18n.t('char_inject_grid_guide')}</span>
            </label>
          {/if}

          <button
            type="button"
            onclick={handleGenerateSpriteSheet}
            disabled={isGenerating}
            class="flex w-full items-center justify-center gap-2 rounded-xl bg-accent py-2.5 text-xs font-extrabold text-accent-ink shadow-md hover:brightness-105 disabled:opacity-40"
          >
            {#if isGenerating}
              <Loader2 size={15} class="animate-spin" />
              <span>{i18n.t('char_generating_sprite')} ({sheetRows * sheetCols}F)...</span>
            {:else}
              <Sparkles size={15} />
              <span>{i18n.t('char_generate_sprite_btn')} ({sheetRows * sheetCols}F)</span>
            {/if}
          </button>
        </aside>
      </div>

    <!-- ====================================================================== -->
    <!-- MODULE 3: Expression Sheet Studio                                      -->
    <!-- ====================================================================== -->
    {:else if activeModule === 'expression'}
      <div class="flex min-h-0 flex-1 overflow-hidden">
        <div class="flex min-w-0 flex-1 flex-col overflow-y-auto p-4">
          {#if exprGenMode === 'portraits'}
            {#if exprPortraitResults.length > 0 || (isGenerating && exprProgressText)}
              <div class="flex flex-col gap-4 rounded-2xl border border-line bg-ink-1/90 p-4 shadow-lg">
                <div class="flex flex-wrap items-center justify-between gap-2 border-b border-line pb-2.5">
                  <div class="flex items-center gap-2">
                    <Smile size={16} class="text-accent" />
                    <span class="text-xs font-extrabold text-fg">
                      {i18n.locale === 'en'
                        ? `Character Expression Portraits (${exprPortraitResults.length})`
                        : `同模完整立绘表情差分 (${exprPortraitResults.length} 张)`}
                    </span>
                    {#if isGenerating && exprProgressText}
                      <span class="flex items-center gap-1.5 rounded-full bg-accent/15 px-2.5 py-0.5 text-[11px] font-bold text-accent">
                        <Loader2 size={11} class="animate-spin" />
                        <span>{exprProgressText}</span>
                      </span>
                    {/if}
                  </div>
                  {#if exprPortraitResults.length > 0 && !isGenerating}
                    <button
                      type="button"
                      onclick={() => (exprPortraitResults = [])}
                      class="flex items-center gap-1 rounded-lg border border-line bg-ink-2 px-2.5 py-1 text-[11px] font-semibold text-fg-muted hover:border-err hover:text-err"
                    >
                      <Trash2 size={11} />
                      <span>{i18n.locale === 'en' ? 'Clear List' : '清空结果'}</span>
                    </button>
                  {/if}
                </div>

                {#if exprPortraitResults.length > 0}
                  <div class="grid grid-cols-1 gap-3.5 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
                    {#each exprPortraitResults as item (item.id)}
                      <div class="flex flex-col overflow-hidden rounded-xl border border-line bg-ink-0 shadow-sm">
                        <div class="flex items-center justify-between border-b border-line bg-ink-2/60 px-2.5 py-1.5 text-[11px]">
                          <span class="truncate font-extrabold text-fg">{item.label}</span>
                          {#if item.asset}
                            <span class="shrink-0 font-mono text-[10px] text-fg-muted">
                              {item.asset.width}×{item.asset.height}
                            </span>
                          {/if}
                        </div>

                        <button
                          type="button"
                          onclick={() =>
                            (previewLightbox = {
                              title: item.label,
                              dataUrl: item.dataUrl,
                              width: item.asset?.width,
                              height: item.asset?.height
                            })}
                          class="checkerboard group relative flex h-64 w-full cursor-zoom-in items-center justify-center p-2 focus:outline-none"
                        >
                          <img
                            src={item.dataUrl}
                            alt={item.label}
                            class="max-h-full max-w-full rounded object-contain"
                          />
                          <span class="pointer-events-none absolute right-2 bottom-2 flex items-center gap-1 rounded-md bg-ink-0/85 px-1.5 py-0.5 text-[10px] font-semibold text-fg opacity-0 shadow transition-opacity group-hover:opacity-100">
                            <Maximize2 size={11} class="text-accent" />
                            <span>{i18n.locale === 'en' ? 'Zoom' : '放大'}</span>
                          </span>
                        </button>

                        <div class="flex flex-wrap items-center justify-between gap-1.5 border-t border-line bg-ink-1 px-2 py-2 text-[11px]">
                          {#if item.asset}
                            <button
                              type="button"
                              onclick={() => appStore.openInStudio(item.asset!)}
                              class="flex items-center gap-1 rounded-md bg-accent px-2 py-1 font-extrabold text-accent-ink hover:brightness-105"
                            >
                              <Sliders size={11} />
                              <span>{i18n.locale === 'en' ? 'To Studio' : '送入工作台抠图'}</span>
                            </button>
                          {/if}
                          <div class="ml-auto flex items-center gap-1">
                            <button
                              type="button"
                              onclick={() => {
                                exprCharRefDataUrl = item.dataUrl;
                                exprCharRefLabel = item.label;
                                exprCharRefAssetId = item.asset?.id ?? '';
                                appStore.toast(
                                  'ok',
                                  i18n.locale === 'en'
                                    ? `Set "${item.label}" as reference portrait`
                                    : `已将「${item.label}」设为参考立绘`
                                );
                              }}
                              class="rounded-md border border-line bg-ink-2 px-2 py-1 font-semibold text-fg hover:border-accent hover:text-accent"
                            >
                              {i18n.locale === 'en' ? 'Use as Ref' : '设为参考图'}
                            </button>
                            <button
                              type="button"
                              onclick={() => handleExportExprPortrait(item)}
                              class="flex items-center gap-1 rounded-md bg-accent/15 px-2 py-1 font-bold text-accent hover:bg-accent hover:text-accent-ink"
                            >
                              <Download size={11} />
                              <span>{i18n.t('char_export_png')}</span>
                            </button>
                          </div>
                        </div>
                      </div>
                    {/each}
                  </div>
                {:else}
                  <div class="flex h-52 flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-line bg-ink-0/60 text-xs text-fg-muted">
                    <Loader2 size={24} class="animate-spin text-accent" />
                    <span class="font-semibold text-fg">{exprProgressText}</span>
                  </div>
                {/if}
              </div>
            {:else}
              <div class="flex flex-1 flex-col items-center justify-center rounded-2xl border border-dashed border-line bg-ink-1/40 p-8 text-center">
                <Smile size={36} class="mb-2 text-accent" />
                <h3 class="text-sm font-extrabold text-fg">
                  {i18n.locale === 'en'
                    ? 'Single Full Expression Portrait Studio'
                    : '同模单张完整立绘表情差分工作台'}
                </h3>
                <p class="mt-1 max-w-md text-xs text-fg-muted">
                  {i18n.locale === 'en'
                    ? 'Select a Reference Character Portrait on the right, pick target expressions, and batch-generate identity-locked full portraits.'
                    : '在右侧锁定一张「角色参考立绘」，勾选所需表情预设（可叠加自定义表情），即可批量生成姿势、服装与比例完全一致的高清表情立绘。'}
                </p>
              </div>
            {/if}
          {:else if exprSheetDataUrl}
            <div class="flex flex-col gap-4 rounded-2xl border border-line bg-ink-1/90 p-4 shadow-lg">
              <div class="flex items-center justify-between border-b border-line pb-2.5">
                <div class="flex items-center gap-2">
                  <Smile size={16} class="text-accent" />
                  <span class="text-xs font-extrabold text-fg">
                    {i18n.t('char_expr_preview_title')} ({exprFrames.length} {i18n.t('char_expr_unit')})
                  </span>
                </div>
              </div>
              <div class="grid grid-cols-3 gap-3">
                {#each exprFrames as ef (ef.index)}
                  <div class="flex flex-col items-center rounded-xl border border-line bg-ink-0 p-3">
                    <button
                      type="button"
                      onclick={() =>
                        (previewLightbox = {
                          title: `${i18n.t('char_expr_item')} #${ef.index + 1}`,
                          dataUrl: ef.dataUrl,
                          width: ef.width,
                          height: ef.height
                        })}
                      class="checkerboard group relative flex h-36 w-full cursor-zoom-in items-center justify-center rounded-lg p-2 focus:outline-none"
                    >
                      <img src={ef.dataUrl} alt="Expr #{ef.index + 1}" class="max-h-32 max-w-full object-contain" />
                      <span class="pointer-events-none absolute right-2 bottom-2 rounded-md bg-ink-0/85 p-1 opacity-0 shadow transition-opacity group-hover:opacity-100">
                        <Maximize2 size={11} class="text-accent" />
                      </span>
                    </button>
                    <div class="mt-2 flex w-full items-center justify-between border-t border-line pt-2 text-[11px]">
                      <span class="font-mono font-bold text-fg-muted">{i18n.t('char_expr_item')} #{ef.index + 1}</span>
                      <button
                        type="button"
                        onclick={async () => {
                          const ts = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
                          await api.exportStudioPng(ef.dataUrl, `expr_${ef.index + 1}_${ts}.png`, true);
                          appStore.toast('ok', `Exported #${ef.index + 1}`);
                        }}
                        class="text-accent hover:underline"
                      >
                        {i18n.t('char_export_png')}
                      </button>
                    </div>
                  </div>
                {/each}
              </div>
            </div>
          {:else}
            <div class="flex flex-1 flex-col items-center justify-center rounded-2xl border border-dashed border-line bg-ink-1/40 p-8 text-center">
              <Smile size={36} class="mb-2 text-accent" />
              <h3 class="text-sm font-extrabold text-fg">{i18n.t('char_expr_empty_title')}</h3>
              <p class="mt-1 max-w-md text-xs text-fg-muted">
                {i18n.t('char_expr_empty_sub')}
              </p>
            </div>
          {/if}
        </div>

        <aside class="flex w-80 shrink-0 flex-col gap-3 overflow-y-auto border-l border-line bg-ink-1/95 p-3.5">
          <span class="text-xs font-extrabold text-fg">{i18n.t('char_expr_cfg_title')}</span>

          <!-- Dedicated Slot: Reference Character Portrait for MOD-03 -->
          <div class="flex flex-col gap-1.5 rounded-xl border border-line bg-ink-0/70 p-2.5">
            <div class="flex items-center justify-between text-[11px]">
              <span class="font-bold text-fg">
                {i18n.locale === 'en' ? 'Reference Portrait' : '角色参考立绘'}
              </span>
              <input
                bind:this={exprCharRefInputEl}
                type="file"
                accept="image/*"
                class="hidden"
                onchange={(e) => {
                  const f = (e.currentTarget as HTMLInputElement).files?.[0];
                  if (f) {
                    const rd = new FileReader();
                    rd.onload = () => {
                      exprCharRefDataUrl = String(rd.result || '');
                      exprCharRefLabel = f.name.replace(/\.[^.]+$/, '');
                      exprCharRefAssetId = '';
                    };
                    rd.readAsDataURL(f);
                  }
                  (e.currentTarget as HTMLInputElement).value = '';
                }}
              />
              <div class="flex items-center gap-2">
                <button
                  type="button"
                  onclick={() => (showExprRefPicker = !showExprRefPicker)}
                  class="font-semibold text-accent hover:underline"
                >
                  {i18n.locale === 'en' ? 'From Library' : '从图库选择'}
                </button>
                <button
                  type="button"
                  onclick={() => exprCharRefInputEl?.click()}
                  class="font-semibold text-accent hover:underline"
                >
                  {exprCharRefDataUrl ? i18n.t('char_change_ref') : i18n.t('char_upload_portrait')}
                </button>
              </div>
            </div>

            {#if showExprRefPicker && galleryAssets.length > 0}
              <div class="grid max-h-28 grid-cols-5 gap-1.5 overflow-y-auto rounded-lg border border-line bg-ink-1 p-1.5">
                {#each galleryAssets.slice(0, 25) as item (item.id)}
                  <button
                    type="button"
                    title={item.prompt || item.id}
                    onclick={() => {
                      setExprCharRefFromAsset(item, true);
                      showExprRefPicker = false;
                    }}
                    class="h-10 w-10 overflow-hidden rounded border border-line bg-ink-0 p-0.5 hover:border-accent"
                  >
                    <img
                      src={assetUrl(item.filePath)}
                      alt={item.prompt}
                      class="h-full w-full object-contain"
                    />
                  </button>
                {/each}
              </div>
            {/if}

            {#if exprCharRefDataUrl}
              <div class="flex items-center justify-between gap-2 rounded-lg border border-accent/40 bg-accent/10 px-2 py-1.5">
                <div class="flex min-w-0 items-center gap-2">
                  <button
                    type="button"
                    onclick={() =>
                      (previewLightbox = {
                        title: exprCharRefLabel || (i18n.locale === 'en' ? 'Reference Portrait' : '角色参考立绘'),
                        dataUrl: exprCharRefDataUrl
                      })}
                    class="shrink-0 cursor-zoom-in rounded border border-line bg-ink-0 p-0.5 hover:border-accent"
                  >
                    <img
                      src={exprCharRefDataUrl}
                      alt="Expression Character Ref"
                      class="h-9 w-9 object-contain"
                    />
                  </button>
                  <div class="flex min-w-0 flex-col">
                    <span class="truncate text-[11px] font-bold text-accent">
                      {exprCharRefLabel || 'Locked'}
                    </span>
                    <span class="text-[10px] text-fg-muted">
                      {i18n.locale === 'en' ? 'Identity & pose anchor' : '锁定角色脸型、服饰与姿势'}
                    </span>
                  </div>
                </div>
                <button
                  type="button"
                  onclick={() => {
                    exprCharRefDataUrl = '';
                    exprCharRefLabel = '';
                    exprCharRefAssetId = '';
                  }}
                  class="text-fg-muted hover:text-err"
                >
                  <X size={13} />
                </button>
              </div>
            {:else}
              <div class="text-[10px] text-fg-dim">
                {i18n.locale === 'en'
                  ? 'Upload portrait, pick from library, or click an asset in the bottom strip'
                  : '上传立绘、从图库选取，或点击底部资产栏一键设为参考立绘'}
              </div>
            {/if}
          </div>

          <!-- Generation Mode Toggle -->
          <div class="flex flex-col gap-1">
            <span class="text-[11px] font-semibold text-fg-muted">
              {i18n.locale === 'en' ? 'Generation Mode' : '生成模式'}
            </span>
            <div class="grid grid-cols-1 gap-1 rounded-xl border border-line bg-ink-0 p-1 text-[11px]">
              <button
                type="button"
                onclick={() => (exprGenMode = 'portraits')}
                class="rounded-lg px-2.5 py-1.5 text-left font-bold transition-colors {exprGenMode === 'portraits'
                  ? 'bg-accent text-accent-ink shadow-sm'
                  : 'text-fg-muted hover:bg-ink-2 hover:text-fg'}"
              >
                {i18n.locale === 'en'
                  ? 'Single Full Portraits (Recommended)'
                  : '单张完整立绘差分 (推荐 · 默认)'}
              </button>
              <button
                type="button"
                onclick={() => (exprGenMode = 'grid')}
                class="rounded-lg px-2.5 py-1.5 text-left font-bold transition-colors {exprGenMode === 'grid'
                  ? 'bg-accent text-accent-ink shadow-sm'
                  : 'text-fg-muted hover:bg-ink-2 hover:text-fg'}"
              >
                {i18n.locale === 'en'
                  ? 'Overview Grid Sheet (2×2 / 2×3)'
                  : '网格速览合集 (2×2 / 2×3)'}
              </button>
            </div>
          </div>

          {#if exprGenMode === 'portraits'}
            <div class="flex flex-col gap-1.5">
              <div class="flex items-center justify-between">
                <span class="text-[11px] font-semibold text-fg-muted">
                  {i18n.locale === 'en' ? 'Expression Presets (Multi-select)' : '表情预设多选'}
                </span>
                <span class="font-mono text-[10px] font-bold text-accent">
                  {selectedExprIds.length} {i18n.locale === 'en' ? 'selected' : '项已选'}
                </span>
              </div>
              <div class="flex flex-wrap gap-1.5">
                {#each EXPRESSION_PRESETS as preset (preset.id)}
                  {@const active = selectedExprIds.includes(preset.id)}
                  <button
                    type="button"
                    onclick={() => toggleExprPreset(preset.id)}
                    class="flex items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-semibold transition-all {active
                      ? 'border-accent bg-accent/15 text-accent'
                      : 'border-line bg-ink-0 text-fg-muted hover:text-fg'}"
                  >
                    {#if active}
                      <Check size={10} strokeWidth={2.5} />
                    {/if}
                    <span>{i18n.locale === 'en' ? preset.labelEn : `${preset.label} ${preset.labelEn}`}</span>
                  </button>
                {/each}
              </div>
            </div>

            <div class="flex flex-col gap-1">
              <span class="text-[11px] font-semibold text-fg-muted">
                {i18n.locale === 'en' ? 'Portrait Resolution' : '单张立绘分辨率'}
              </span>
              <select
                bind:value={exprPortraitSize}
                class="w-full rounded-lg border border-line bg-ink-0 px-2.5 py-1.5 text-xs font-semibold text-fg outline-none focus:border-accent"
              >
                <option value="auto">
                  {i18n.locale === 'en' ? 'Auto Match Reference Ratio' : '自动匹配参考图比例'}
                </option>
                <option value="1024x1536">1024 × 1536 (竖屏立绘)</option>
                <option value="1024x1024">1024 × 1024 (1:1 方图)</option>
                <option value="1536x1024">1536 × 1024 (3:2 横图)</option>
              </select>
            </div>

            <div class="flex flex-col gap-1">
              <span class="text-[11px] font-semibold text-fg-muted">
                {i18n.locale === 'en' ? 'Custom Expressions (Optional)' : '自定义附加表情 (可选 · 逗号或换行分隔)'}
              </span>
              <textarea
                rows="3"
                bind:value={exprPrompt}
                placeholder={i18n.locale === 'en'
                  ? 'Optional extra expressions separated by comma or newline (e.g. wink, sleepy, battle cry)...'
                  : '可选补充自定义表情，逗号或换行分隔（如：眨眼wink, 困倦打哈欠, 战吼）...'}
                class="w-full resize-y rounded-xl border border-line bg-ink-0 p-2.5 text-xs leading-relaxed text-fg outline-none focus:border-accent"
              ></textarea>
            </div>

            <button
              type="button"
              onclick={handleGenerateExpressionSheet}
              disabled={isGenerating}
              class="flex w-full items-center justify-center gap-2 rounded-xl bg-accent py-2.5 text-xs font-extrabold text-accent-ink shadow-md hover:brightness-105 disabled:opacity-50"
            >
              {#if isGenerating}
                <Loader2 size={15} class="animate-spin" />
                <span class="truncate">{exprProgressText || (i18n.locale === 'en' ? 'Generating...' : '生成中...')}</span>
              {:else}
                <Sparkles size={15} />
                <span>
                  {i18n.locale === 'en' ? 'Generate Expression Portraits' : '批量生成单张表情立绘'}
                </span>
              {/if}
            </button>
          {:else}
            <div class="flex flex-col gap-1">
              <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_grid_spec_label')}</span>
              <select
                bind:value={exprGrid}
                onchange={() => rebuildExpressionSlices()}
                class="w-full rounded-lg border border-line bg-ink-0 px-2.5 py-1.5 text-xs font-semibold text-fg"
              >
                <option value="2x3">2 × 3 (6 Expressions)</option>
                <option value="2x2">2 × 2 (4 Expressions)</option>
              </select>
            </div>

            <div class="flex flex-col gap-1">
              <span class="text-[11px] font-semibold text-fg-muted">{i18n.t('char_expr_prompt_label')}</span>
              <textarea
                rows="5"
                bind:value={exprPrompt}
                placeholder={i18n.t('char_expr_prompt_ph')}
                class="w-full resize-y rounded-xl border border-line bg-ink-0 p-2.5 text-xs leading-relaxed text-fg outline-none focus:border-accent"
              ></textarea>
            </div>

            <button
              type="button"
              onclick={handleGenerateExpressionSheet}
              disabled={isGenerating}
              class="flex w-full items-center justify-center gap-2 rounded-xl bg-accent py-2.5 text-xs font-extrabold text-accent-ink shadow-md hover:brightness-105 disabled:opacity-50"
            >
              {#if isGenerating}
                <Loader2 size={15} class="animate-spin" />
                <span>{i18n.locale === 'en' ? 'Generating Grid...' : '正在生成表情网格...'}</span>
              {:else}
                <Sparkles size={15} />
                <span>{i18n.t('char_generate_expr_btn')}</span>
              {/if}
            </button>
          {/if}
        </aside>
      </div>

    <!-- ====================================================================== -->
    <!-- MODULE 4: 3D Pose & Keyframe Studio                                    -->
    <!-- ====================================================================== -->
    {:else if activeModule === 'pose3d'}
      <Pose3DStudio
        {externalMcpClip}
        onApplyToSpriteStudio={(dataUrl, rows, cols, actionName, actionId) => {
          spritePoseRefDataUrl = dataUrl;
          spritePoseRefLabel = `3D: ${actionName}`;
          spritePoseRefIsManual = false;
          sheetRows = rows;
          sheetCols = cols;
          gridPreset = `${rows}x${cols}`;
          if (actionId) {
            quickPoseActionId = actionId;
          }
          quickPoseCameraId = 'follow_clip';
          void loadPoseClips();
          activeModule = 'spritesheet';
          appStore.toast(
            'ok',
            i18n.locale === 'en'
              ? `Loaded ${rows}×${cols} 3D pose reference into Sprite Studio`
              : `已将 ${rows}×${cols} 3D 动作参考图送入序列帧工坊`
          );
        }}
      />
    {/if}

    <!-- ====================================================================== -->
    <!-- BOTTOM FILMSTRIP: Explicit Role-Separated Actions per Module!          -->
    <!-- ====================================================================== -->
    <div class="flex h-28 shrink-0 flex-col border-t border-line bg-ink-1/95 px-4 py-2">
      <div class="mb-1.5 flex items-center justify-between text-xs">
        <div class="flex items-center gap-2">
          <FolderOpen size={13} class="text-accent" />
          <span class="font-bold text-fg">
            {#if activeModule === 'spritesheet'}
              {i18n.t('char_filmstrip_sprite_hint')}
            {:else}
              {i18n.t('char_filmstrip_default_hint')}
            {/if}
          </span>
          <select
            bind:value={charProjectFilter}
            onchange={() => refreshGallery()}
            class="rounded-md border border-line bg-ink-0 px-2 py-0.5 text-[11px] font-semibold text-fg outline-none focus:border-accent"
          >
            <option value="_all">{i18n.t('project_all')}</option>
            {#each appStore.projects as p (p.name)}
              <option value={p.name}>{p.name} ({p.assetCount})</option>
            {/each}
          </select>
        </div>

        <button
          type="button"
          onclick={() => refreshGallery()}
          class="flex items-center gap-1 text-[11px] text-fg-muted hover:text-fg"
        >
          <RefreshCw size={11} />
          <span>{i18n.t('studio_refresh')}</span>
        </button>
      </div>

      <div
        class="filmstrip-scroll flex flex-1 items-center gap-2.5 overflow-x-auto pb-1"
        onwheel={(e) => {
          if (e.deltaY !== 0) {
            e.preventDefault();
            e.currentTarget.scrollLeft += e.deltaY;
          }
        }}
      >
        {#each galleryAssets as item (item.id)}
          {#if activeModule === 'spritesheet'}
            <button
              type="button"
              onclick={() => loadSpriteSheetAsset(item, true)}
              oncontextmenu={(e) => openCharContextMenu(e, item)}
              title="{item.prompt || item.filePath} ({item.width}×{item.height})"
              class="group relative h-16 w-16 shrink-0 overflow-hidden rounded-xl border transition-all {spriteSheetAssetId === item.id
                ? 'border-accent ring-2 ring-accent/40'
                : 'border-line bg-ink-0 hover:border-accent'}"
            >
              <img
                src={assetUrl(item.filePath)}
                alt={item.prompt}
                draggable="false"
                class="h-full w-full object-contain p-1"
              />
            </button>
          {:else}
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div
              oncontextmenu={(e) => openCharContextMenu(e, item)}
              title="{item.prompt || item.filePath} ({item.width}×{item.height})"
              class="group relative h-16 w-16 shrink-0 overflow-hidden rounded-xl border border-line bg-ink-0 transition-all hover:border-accent"
            >
              <img
                src={assetUrl(item.filePath)}
                alt={item.prompt}
                class="h-full w-full object-contain p-1"
              />
              {#if activeModule === 'turnaround_skin'}
                <button
                  type="button"
                  onclick={() => setDesignAnchorFromAsset(item, true)}
                  class="absolute inset-0 flex items-center justify-center bg-ink-0/80 text-[10px] font-extrabold text-accent opacity-0 transition-opacity group-hover:opacity-100"
                >
                  {i18n.t('char_btn_set_design')}
                </button>
              {:else}
                <button
                  type="button"
                  onclick={() => setExprCharRefFromAsset(item, true)}
                  class="absolute inset-0 flex items-center justify-center bg-ink-0/80 text-[10px] font-extrabold text-accent opacity-0 transition-opacity group-hover:opacity-100"
                >
                  {i18n.t('char_btn_set_expr')}
                </button>
              {/if}
            </div>
          {/if}
        {/each}
      </div>
    </div>
  </div>
</div>

<!-- Full-Screen Image Preview Lightbox Modal -->
{#if previewLightbox}
  <div
    role="dialog"
    tabindex="-1"
    onclick={() => (previewLightbox = null)}
    onkeydown={(e) => e.key === 'Escape' && (previewLightbox = null)}
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-8 backdrop-blur-md"
  >
    <div
      role="presentation"
      onclick={(e) => e.stopPropagation()}
      class="relative flex max-h-full max-w-5xl flex-col overflow-hidden rounded-2xl border border-line-strong bg-ink-1 shadow-2xl"
    >
      <div class="checkerboard flex max-h-[78vh] min-h-[240px] min-w-[320px] items-center justify-center overflow-auto p-5">
        <img
          src={previewLightbox.dataUrl}
          alt={previewLightbox.title}
          draggable="false"
          onload={(e) => {
            const img = e.currentTarget as HTMLImageElement;
            if (previewLightbox && (!previewLightbox.width || !previewLightbox.height)) {
              previewLightbox = {
                ...previewLightbox,
                width: img.naturalWidth || img.width,
                height: img.naturalHeight || img.height
              };
            }
          }}
          class="max-h-[72vh] max-w-[82vw] object-contain"
        />
      </div>
      <div class="flex items-center justify-between gap-4 border-t border-line bg-ink-0 px-5 py-3">
        <div class="flex min-w-0 flex-1 items-center gap-2.5">
          <span class="truncate text-xs font-bold text-fg">{previewLightbox.title}</span>
          {#if previewLightbox.width && previewLightbox.height}
            <span class="shrink-0 rounded bg-accent/15 px-2 py-0.5 font-mono text-[11px] font-bold text-accent">
              {previewLightbox.width}×{previewLightbox.height}
            </span>
          {/if}
        </div>
        <div class="flex shrink-0 items-center gap-2">
          <button
            type="button"
            onclick={handleExportLightboxPng}
            class="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-extrabold text-accent-ink hover:brightness-110"
          >
            <Download size={14} />
            <span>{i18n.t('char_export_png')}</span>
          </button>
          <button
            type="button"
            onclick={() => (previewLightbox = null)}
            class="flex items-center gap-1 rounded-lg border border-line bg-ink-2 px-2.5 py-1.5 text-xs font-semibold text-fg-muted hover:text-fg"
          >
            <X size={14} />
            <span>{i18n.locale === 'en' ? 'Close' : '关闭'}</span>
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}

<!-- Right-Click Secondary Context Menu for Bottom Filmstrip -->
{#if charContextMenu}
  {@const target = charContextMenu.asset}
  <div
    role="menu"
    tabindex="-1"
    onclick={(e) => e.stopPropagation()}
    onkeydown={(e) => e.key === 'Escape' && (charContextMenu = null)}
    style="left: {charContextMenu.x}px; top: {charContextMenu.y}px;"
    class="fixed z-50 flex w-56 flex-col gap-0.5 rounded-xl border border-line-strong bg-ink-1/95 p-1.5 text-xs shadow-2xl backdrop-blur-xl"
  >
    {#if activeModule === 'spritesheet'}
      <button
        type="button"
        onclick={() => {
          charContextMenu = null;
          void loadSpriteSheetAsset(target, true);
        }}
        class="flex items-center gap-2 rounded-lg bg-accent/15 px-2.5 py-1.5 text-left font-bold text-accent hover:bg-accent hover:text-accent-ink"
      >
        <Film size={13} />
        <span>{i18n.locale === 'en' ? 'Load into Sprite Slicer' : '载入序列帧切帧'}</span>
      </button>
    {:else if activeModule === 'turnaround_skin'}
      <button
        type="button"
        onclick={() => {
          charContextMenu = null;
          void setDesignAnchorFromAsset(target, true);
        }}
        class="flex items-center gap-2 rounded-lg bg-accent/15 px-2.5 py-1.5 text-left font-bold text-accent hover:bg-accent hover:text-accent-ink"
      >
        <Users size={13} />
        <span>{i18n.locale === 'en' ? 'Set as Turnaround Anchor' : '设为三视图设定基准'}</span>
      </button>
    {:else}
      <button
        type="button"
        onclick={() => {
          charContextMenu = null;
          if (activeModule !== 'expression') activeModule = 'expression';
          void setExprCharRefFromAsset(target, true);
        }}
        class="flex items-center gap-2 rounded-lg bg-accent/15 px-2.5 py-1.5 text-left font-bold text-accent hover:bg-accent hover:text-accent-ink"
      >
        <Smile size={13} />
        <span>{i18n.locale === 'en' ? 'Set as Expression Ref' : '设为表情参考立绘'}</span>
      </button>
    {/if}

    <button
      type="button"
      onclick={() => {
        charContextMenu = null;
        void setSpriteCharRefFromAsset(target, true);
      }}
      class="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left font-semibold text-fg hover:bg-ink-2 hover:text-accent"
    >
      <Shirt size={13} />
      <span>{i18n.locale === 'en' ? 'Set as Sprite Char Ref' : '设为序列帧外观参考'}</span>
    </button>

    <button
      type="button"
      onclick={() => {
        charContextMenu = null;
        appStore.openInStudio(target);
      }}
      class="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left font-medium text-fg hover:bg-ink-2 hover:text-accent"
    >
      <Sliders size={13} />
      <span>{i18n.t('asset_send_to_studio')}</span>
    </button>

    <button
      type="button"
      onclick={() => {
        charContextMenu = null;
        appStore.openInDecompose(target);
      }}
      class="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left font-medium text-fg hover:bg-ink-2 hover:text-accent"
    >
      <Layers size={13} />
      <span>{i18n.locale === 'en' ? 'Send to Layer Split' : '送入拆图工坊'}</span>
    </button>

    <button
      type="button"
      onclick={() => {
        charContextMenu = null;
        void openAssetInLightbox(target);
      }}
      class="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left font-medium text-fg hover:bg-ink-2 hover:text-accent"
    >
      <Eye size={13} />
      <span>{i18n.locale === 'en' ? 'Zoom / Preview Large' : '放大查看'}</span>
    </button>

    <button
      type="button"
      onclick={() => {
        charContextMenu = null;
        void api.revealInExplorer(target.filePath);
      }}
      class="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left font-medium text-fg hover:bg-ink-2"
    >
      <FolderOpen size={13} />
      <span>{i18n.locale === 'en' ? 'Open Containing Folder' : '打开所在目录'}</span>
    </button>

    <div class="my-0.5 h-px bg-line"></div>

    <button
      type="button"
      onclick={() => {
        charContextMenu = null;
        void handleDeleteGalleryAsset(target);
      }}
      class="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left font-medium text-err hover:bg-err hover:text-white"
    >
      <Trash2 size={13} />
      <span>{i18n.locale === 'en' ? 'Delete Image' : '删除图片'}</span>
    </button>
  </div>
{/if}
