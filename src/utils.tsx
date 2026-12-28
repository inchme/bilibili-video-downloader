import { DropdownOption, NIcon } from 'naive-ui'
import { ref, nextTick, render, h } from 'vue'
import { PhChecks, PhCheck, PhX } from '@phosphor-icons/vue'
import { SelectionEvent } from '@viselect/vue'
import TaskToQueueAnimation from './components/TaskToQueueAnimation.vue'
import { EpisodeInfo } from './panes/SearchPane/components/EpisodeCard.vue'
import { AudioQuality, CodecType, VideoQuality } from './bindings'

function tryParseUrl(url: string): URL | undefined {
  try {
    return new URL(url)
  } catch {
    return undefined
  }
}

export function extractAid(url: string): number | undefined {
  const parsedUrl = tryParseUrl(url)
  if (parsedUrl === undefined) {
    return
  }
  const pathname = parsedUrl.pathname
  const segments = pathname.split('/')
  for (const segment of segments) {
    if (segment.toLowerCase().startsWith('av')) {
      const aidString = segment.substring(2)
      const aid = parseInt(aidString, 10)
      if (!isNaN(aid)) {
        return aid
      }
    }
  }
}

export function extractBvid(url: string): string | undefined {
  const parsedUrl = tryParseUrl(url)
  if (parsedUrl === undefined) {
    return
  }
  const pathname = parsedUrl.pathname
  const segments = pathname.split('/')
  for (const segment of segments) {
    if (segment.toLowerCase().startsWith('bv')) {
      return segment
    }
  }
}

export function extractEpId(url: string): number | undefined {
  const parsedUrl = tryParseUrl(url)
  if (parsedUrl === undefined) {
    return
  }
  const pathname = parsedUrl.pathname
  const segments = pathname.split('/')
  for (const segment of segments) {
    if (segment.toLowerCase().startsWith('ep')) {
      const epIdString = segment.substring(2)
      const epId = parseInt(epIdString, 10)
      if (!isNaN(epId)) {
        return epId
      }
    }
  }
}

export function extractSeasonId(url: string): number | undefined {
  const parsedUrl = tryParseUrl(url)
  if (parsedUrl === undefined) {
    return
  }
  const pathname = parsedUrl.pathname
  const segments = pathname.split('/')
  for (const segment of segments) {
    if (segment.toLowerCase().startsWith('ss')) {
      const seasonIdString = segment.substring(2)
      const seasonId = parseInt(seasonIdString, 10)
      if (!isNaN(seasonId)) {
        return seasonId
      }
    }
  }
}

export function extractUid(url: string): number | undefined {
  const parsedUrl = tryParseUrl(url)
  if (parsedUrl === undefined) {
    return
  }
  if (parsedUrl.hostname === 'space.bilibili.com') {
    const segments = parsedUrl.pathname.split('/')
    const uidSegment = segments[1]
    const uid = parseInt(uidSegment, 10)
    if (!isNaN(uid)) {
      return uid
    }
  }
}

export function extractMediaListId(url: string): number | undefined {
  const parsedUrl = tryParseUrl(url)
  if (parsedUrl === undefined) {
    return
  }
  const params = new URLSearchParams(parsedUrl.search)
  const fid = params.get('fid')
  if (fid !== null) {
    const mediaListId = parseInt(fid, 10)
    if (!isNaN(mediaListId)) {
      return mediaListId
    }
  }
}

export function useEpisodeDropdown(onCheck: () => void, onUncheck: () => void, onSelectAll: () => void) {
  const dropdownX = ref<number>(0)
  const dropdownY = ref<number>(0)
  const dropdownShowing = ref<boolean>(false)
  const dropdownOptions: DropdownOption[] = [
    {
      label: '勾选',
      key: 'check',
      icon: () => (
        <NIcon size="20">
          <PhCheck />
        </NIcon>
      ),
      props: {
        onClick: onCheck,
      },
    },
    {
      label: '取消勾选',
      key: 'uncheck',
      icon: () => (
        <NIcon size="20">
          <PhX />
        </NIcon>
      ),
      props: {
        onClick: onUncheck,
      },
    },
    {
      label: '全选',
      key: 'select-all',
      icon: () => (
        <NIcon size="20">
          <PhChecks />
        </NIcon>
      ),
      props: {
        onClick: onSelectAll,
      },
    },
  ]

  async function showDropdown(e: MouseEvent) {
    dropdownShowing.value = false
    await nextTick()
    dropdownShowing.value = true
    dropdownX.value = e.clientX
    dropdownY.value = e.clientY
  }

  return {
    dropdownX,
    dropdownY,
    dropdownShowing,
    dropdownOptions,
    showDropdown,
  }
}

export function useEpisodeSelection() {
  const selectedIds = ref<Set<number>>(new Set())

  function extractIds(elements: Element[]): number[] {
    return elements
      .map((element) => element.getAttribute('data-key'))
      .filter(Boolean)
      .map(Number)
  }

  function updateSelectedIds({
    store: {
      changed: { added, removed },
    },
  }: SelectionEvent) {
    extractIds(added).forEach((id) => selectedIds.value.add(id))
    extractIds(removed).forEach((id) => selectedIds.value.delete(id))
  }

  function unselectAll({ event, selection }: SelectionEvent) {
    if (!event?.ctrlKey && !event?.metaKey) {
      selection.clearSelection()
      selectedIds.value.clear()
    }
  }

  return {
    selectedIds,
    updateSelectedIds,
    unselectAll,
  }
}

export function playTaskToQueueAnimation(from: Element, to: Element) {
  const startRect = from.getBoundingClientRect()
  const endRect = to.getBoundingClientRect()

  const container = document.createElement('div')
  document.body.appendChild(container)

  const taskToQueueAnimation = h(TaskToQueueAnimation, {
    startX: startRect.left + startRect.width / 2,
    startY: startRect.top + startRect.height / 2,
    endX: endRect.left + endRect.width / 2,
    endY: endRect.top + endRect.height / 2,
    onAnimationEnd: () => {
      render(null, container)
      document.body.removeChild(container)
    },
  })

  render(taskToQueueAnimation, container)
}

// el是否至少有一部分在可视区域内
export function isElementInViewport(el: Element): boolean {
  const rect = el.getBoundingClientRect()
  const viewportHeight = window.innerHeight || document.documentElement.clientHeight
  const viewportWidth = window.innerWidth || document.documentElement.clientWidth

  // 检查垂直方向上是否有交集
  const verticalInView = rect.bottom > 0 && rect.top < viewportHeight

  // 检查水平方向上是否有交集
  const horizontalInView = rect.right > 0 && rect.left < viewportWidth

  // 必须同时在垂直和水平方向上都有交集，才算部分可见
  return verticalInView && horizontalInView
}

export function useEpisodeCard(
  downloadEpisode: (episodeInfo: EpisodeInfo) => Promise<void>,
  checkboxChecked?: (episodeInfo: EpisodeInfo) => boolean,
  handleCheckboxClick?: (episodeInfo: EpisodeInfo) => void,
  handleContextMenu?: (episodeInfo: EpisodeInfo) => void,
) {
  return {
    downloadEpisode,
    checkboxChecked,
    handleCheckboxClick,
    handleContextMenu,
  }
}

export function ensureHttps(url: string): string {
  if (url.startsWith('//')) {
    return `https:${url}`
  }
  if (url.startsWith('http://')) {
    return url.replace('http://', 'https://')
  }
  return url
}

const videoQualityNameMap: Record<VideoQuality, string> = {
  Unknown: '未知',
  '240P': '240P 极速',
  '360P': '360P 流畅',
  '480P': '480P 标清',
  '720P': '720P 准高清',
  '720P60': '720P 60帧',
  '1080P': '1080P 高清',
  AiRepair: 'AI智能修复',
  '1080P+': '1080P 高码率',
  '1080P60': '1080P 60帧',
  '4K': '4K 超高清',
  HDR: 'HDR 真彩色',
  Dolby: '杜比视界',
  '8K': '8K 超高清',
}

export function getVideoQualityName(quality: VideoQuality, customMap?: Partial<Record<VideoQuality, string>>): string {
  return customMap?.[quality] ?? videoQualityNameMap[quality]
}

const audioQualityNameMap: Record<AudioQuality, string> = {
  Unknown: '未知',
  '64K': '64K',
  '132K': '132K',
  '192K': '192K',
  Dolby: '杜比全景声',
  HiRes: 'Hi-Res 无损',
}

export function getAudioQualityName(quality: AudioQuality, customMap?: Partial<Record<AudioQuality, string>>): string {
  return customMap?.[quality] ?? audioQualityNameMap[quality]
}

const codecTypeNameMap: Record<CodecType, string> = {
  Unknown: '未知',
  Audio: '音频',
  AVC: 'AVC',
  HEVC: 'HEVC',
  AV1: 'AV1',
}

export function getCodecTypeName(codecType: CodecType, customMap?: Partial<Record<CodecType, string>>): string {
  return customMap?.[codecType] ?? codecTypeNameMap[codecType]
}

export interface BatchAddItemResult {
  ok: boolean
  rateLimited?: boolean
}

export interface BatchAddOptions<T> {
  items: T[]
  worker: (item: T) => Promise<BatchAddItemResult>
  shouldCancel: () => boolean
  onProgress?: (completed: number, total: number) => void
  onItemSuccess?: (item: T) => void
  concurrency?: number
  delayMs?: number
  maxConsecutiveRateLimits?: number
}

export interface BatchAddSummary {
  successCount: number
  failCount: number
  canceled: boolean
  rateLimited: boolean
}

export function isRateLimitError(error: unknown): boolean {
  const text = typeof error === 'string' ? error : JSON.stringify(error ?? '')
  return text.includes('412') || text.includes('Precondition Failed') || text.includes('风控限制')
}

export async function runBatchAdd<T>(options: BatchAddOptions<T>): Promise<BatchAddSummary> {
  const {
    items,
    worker,
    shouldCancel,
    onProgress,
    onItemSuccess,
    concurrency = 2,
    delayMs = 80,
    maxConsecutiveRateLimits = 2,
  } = options

  const total = items.length
  let nextIndex = 0
  let completed = 0
  let successCount = 0
  let failCount = 0
  let consecutiveRateLimits = 0
  let rateLimited = false
  let canceled = false

  const workerCount = Math.max(1, Math.min(concurrency, total))

  async function runWorker(workerIdx: number) {
    if (workerIdx > 0 && delayMs > 0) {
      await new Promise((resolve) => setTimeout(resolve, workerIdx * delayMs))
    }

    while (true) {
      if (shouldCancel()) {
        canceled = true
        break
      }
      if (rateLimited) {
        break
      }
      const currentIdx = nextIndex
      if (currentIdx >= total) {
        break
      }
      nextIndex += 1
      const item = items[currentIdx]

      const res = await worker(item)
      completed += 1
      if (res.ok) {
        successCount += 1
        consecutiveRateLimits = 0
        onItemSuccess?.(item)
      } else {
        failCount += 1
        if (res.rateLimited) {
          consecutiveRateLimits += 1
          if (consecutiveRateLimits >= maxConsecutiveRateLimits) {
            rateLimited = true
          }
        } else {
          consecutiveRateLimits = 0
        }
      }
      onProgress?.(completed, total)

      if (delayMs > 0 && !shouldCancel() && !rateLimited && nextIndex < total) {
        await new Promise((resolve) => setTimeout(resolve, delayMs))
      }
    }
  }

  await Promise.all(Array.from({ length: workerCount }, (_, idx) => runWorker(idx)))

  if (shouldCancel()) {
    canceled = true
  }

  return { successCount, failCount, canceled, rateLimited }
}
