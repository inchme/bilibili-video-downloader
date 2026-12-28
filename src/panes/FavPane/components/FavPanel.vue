<script setup lang="ts">
import { computed, inject, onMounted, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import { commands, FavFolders, Folder, FavInfo, MediaInFav } from '../../../bindings.ts'
import { PartialSelectionOptions, SelectionArea } from '@viselect/vue'
import {
  BatchAddItemResult,
  isRateLimitError,
  runBatchAdd,
  useEpisodeDropdown,
  useEpisodeSelection,
} from '../../../utils.tsx'
import { NButton, NDropdown, NPagination, NSelect, SelectOption, useMessage } from 'naive-ui'
import { searchPaneRefKey } from '../../../injection_keys.ts'
import FavCard from './FavCard.vue'

const favInfo = defineModel<FavInfo>('favInfo', { required: true })

const message = useMessage()
const searchPaneRef = inject(searchPaneRefKey)

const favFolders = ref<FavFolders>()
const selectedMediaListId = ref<number>(favInfo.value.info.id)
const currentPage = ref<number>(1)
let lastMediaListId = favInfo.value.info.id
let lastOwnerMid = favInfo.value.info.mid

const selectedFolder = computed<Folder | undefined>(() => {
  return favFolders.value?.list.find((folder) => folder.id === selectedMediaListId.value)
})

const selectOptions = computed<SelectOption[]>(() => {
  if (favFolders.value === undefined) {
    return []
  }
  return favFolders.value.list.map((folder) => ({
    label: folder.title,
    value: folder.id,
  }))
})

const pageCount = computed<number>(() => {
  const mediaCount =
    favInfo.value.info.id === selectedMediaListId.value
      ? (favInfo.value.info.media_count ?? selectedFolder.value?.media_count ?? 0)
      : (selectedFolder.value?.media_count ?? favInfo.value.info.media_count ?? 0)
  return Math.max(1, Math.ceil(mediaCount / 36))
})

const currentPageDownloadableIds = computed<number[]>(() => {
  return (favInfo.value.medias ?? []).filter((media) => media.attr === 0 && media.type === 2).map((media) => media.id)
})

const allCurrentPageChecked = computed<boolean>(() => {
  return (
    currentPageDownloadableIds.value.length > 0 &&
    currentPageDownloadableIds.value.every((id) => checkedIds.value.has(id))
  )
})

const checkedCount = computed<number>(() => checkedIds.value.size)

const selectingAllFolder = ref<boolean>(false)
const selectAllProgressText = ref<string>('全选整个收藏夹')
let folderFetchToken = 0
const allFolderCache = new Map<number, { ids: number[]; skipped: number }>()

const downloadingChecked = ref<boolean>(false)
const cancelBatchDownload = ref<boolean>(false)
const batchDownloadProgressText = ref<string>('')

async function loadFavFolders(mid: number) {
  const result = await commands.getFavFolders(mid)
  if (result.status === 'error') {
    console.error(result.error)
    return
  }
  if (mid === lastOwnerMid) {
    favFolders.value = result.data
  }
}

onMounted(async () => {
  await loadFavFolders(favInfo.value.info.mid)
})

onUnmounted(() => {
  folderFetchToken += 1
  cancelBatchDownload.value = true
})

watch(
  () => selectedMediaListId.value,
  (newId) => {
    if (favFolders.value === undefined || newId === favInfo.value.info.id) {
      return
    }
    getFav(1)
  },
)

async function getFav(page: number) {
  currentPage.value = page
  const result = await commands.getFavInfo({ media_list_id: selectedMediaListId.value, pn: page })
  if (result.status === 'error') {
    console.error(result.error)
    message.error('获取收藏夹页面失败，请稍后重试')
    return
  }
  favInfo.value = result.data
}

const favCardRefs = useTemplateRef<InstanceType<typeof FavCard>[]>('favCardRefs')
const favCardRefsMap = computed<Map<number, InstanceType<typeof FavCard>>>(() => {
  const map = new Map<number, InstanceType<typeof FavCard>>()
  favCardRefs.value?.forEach((card) => map.set(card.media.id, card))
  return map
})

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.fav-panel-selection-container',
}
const selectionAreaRef = useTemplateRef('selectionAreaRef')
const { selectedIds, updateSelectedIds, unselectAll } = useEpisodeSelection()
const checkedIds = ref<Set<number>>(new Set())

watch(favInfo, async (newFav) => {
  selectedIds.value.clear()
  selectionAreaRef.value?.selection?.clearSelection()
  selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })

  if (newFav.info.mid !== lastOwnerMid) {
    lastOwnerMid = newFav.info.mid
    favFolders.value = undefined
    await loadFavFolders(newFav.info.mid)
  }

  if (newFav.info.id !== lastMediaListId) {
    lastMediaListId = newFav.info.id
    selectedMediaListId.value = newFav.info.id
    currentPage.value = 1
    checkedIds.value.clear()
    allFolderCache.clear()
    folderFetchToken += 1
    selectingAllFolder.value = false
    selectAllProgressText.value = '全选整个收藏夹'
    cancelBatchDownload.value = true
  }
})

const { dropdownX, dropdownY, dropdownShowing, dropdownOptions, showDropdown } = useEpisodeDropdown(
  () => {
    selectedIds.value.forEach((aid) => checkedIds.value.add(aid))
    dropdownShowing.value = false
  },
  () => {
    selectedIds.value.forEach((aid) => checkedIds.value.delete(aid))
    dropdownShowing.value = false
  },
  () => {
    currentPageDownloadableIds.value.forEach((id) => selectedIds.value.add(id))
    dropdownShowing.value = false
  },
)

const { downloadEpisode, checkboxChecked, handleCheckboxClick, handleContextMenu } = useFavCard(
  async (media: MediaInFav) => {
    await downloadNormalEpisode(media.id)
  },
  (media: MediaInFav) => {
    return checkedIds.value.has(media.id)
  },
  (media: MediaInFav) => {
    const checked = checkedIds.value.has(media.id)
    if (checked) {
      checkedIds.value.delete(media.id)
    } else {
      checkedIds.value.add(media.id)
    }
  },
  (media: MediaInFav) => {
    if (selectedIds.value.has(media.id)) {
      return
    }

    selectedIds.value.clear()
    selectedIds.value.add(media.id)
    const selection = selectionAreaRef.value?.selection
    if (selection) {
      selection.clearSelection()
      selection.select(`[data-key="${media.id}"]`)
    }
  },
)

function toggleSelectCurrentPage() {
  if (currentPageDownloadableIds.value.length === 0) {
    return
  }
  if (allCurrentPageChecked.value) {
    currentPageDownloadableIds.value.forEach((id) => checkedIds.value.delete(id))
  } else {
    currentPageDownloadableIds.value.forEach((id) => checkedIds.value.add(id))
  }
}

function clearCheckedIds() {
  checkedIds.value.clear()
}

function applyFolderSelection(ids: number[], skipped: number) {
  ids.forEach((id) => checkedIds.value.add(id))
  if (skipped > 0) {
    message.success(`已全选收藏夹共 ${ids.length} 个可下载视频（已跳过 ${skipped} 个失效或不支持的条目）`)
  } else {
    message.success(`已全选收藏夹共 ${ids.length} 个可下载视频`)
  }
}

async function selectAllInFolder() {
  if (selectingAllFolder.value || downloadingChecked.value) {
    return
  }
  const targetId = selectedMediaListId.value
  const cached = allFolderCache.get(targetId)
  if (cached !== undefined) {
    applyFolderSelection(cached.ids, cached.skipped)
    return
  }

  const MAX_PAGES = 500
  let totalPages = Math.min(MAX_PAGES, pageCount.value)
  const token = ++folderFetchToken
  selectingAllFolder.value = true
  selectAllProgressText.value = `加载 0/${totalPages} 页`

  const idSet = new Set<number>()
  let skipped = 0
  let completed = true

  try {
    for (let page = 1; page <= totalPages && page <= MAX_PAGES; page += 1) {
      if (token !== folderFetchToken || targetId !== selectedMediaListId.value) {
        return
      }

      let pageData: FavInfo
      if (page === currentPage.value && favInfo.value.info.id === targetId) {
        pageData = favInfo.value
      } else {
        const result = await commands.getFavInfo({ media_list_id: targetId, pn: page })
        if (token !== folderFetchToken || targetId !== selectedMediaListId.value) {
          return
        }
        if (result.status === 'error') {
          console.error(result.error)
          message.error(`拉取第 ${page} 页失败，已保留已加载的 ${idSet.size} 个视频`)
          completed = false
          break
        }
        pageData = result.data
      }

      const dynamicPages = Math.min(MAX_PAGES, Math.max(1, Math.ceil((pageData.info.media_count ?? 0) / 36)))
      totalPages = Math.max(totalPages, dynamicPages)

      const medias = pageData.medias ?? []
      for (const media of medias) {
        if (media.attr === 0 && media.type === 2) {
          idSet.add(media.id)
        } else {
          skipped += 1
        }
      }

      selectAllProgressText.value = `加载 ${page}/${totalPages} 页`
      if (!pageData.has_more) {
        break
      }
      if (page === totalPages && totalPages < MAX_PAGES) {
        totalPages += 1
      }
      if (page < MAX_PAGES) {
        await new Promise((resolve) => setTimeout(resolve, 150))
      }
    }

    if (token !== folderFetchToken || targetId !== selectedMediaListId.value) {
      return
    }

    const ids = Array.from(idSet)
    if (completed) {
      allFolderCache.set(targetId, { ids, skipped })
    }
    applyFolderSelection(ids, skipped)
  } finally {
    if (token === folderFetchToken) {
      selectingAllFolder.value = false
      selectAllProgressText.value = '全选整个收藏夹'
    }
  }
}

async function downloadNormalEpisode(aid: number): Promise<BatchAddItemResult> {
  // 获取普通视频信息，用于创建下载任务
  const result = await commands.getNormalInfo({ Aid: aid })
  if (result.status === 'error') {
    console.error(result.error)
    return { ok: false, rateLimited: isRateLimitError(result.error) }
  }
  // 创建下载任务
  await commands.createDownloadTasks({ Normal: { info: result.data, aid_cid_pairs: [[aid, null]] } })
  return { ok: true }
}

function stopBatchDownload() {
  cancelBatchDownload.value = true
}

async function downloadCheckedEpisodes() {
  if (downloadingChecked.value || checkedIds.value.size === 0) {
    return
  }

  const aids = Array.from(checkedIds.value)
  downloadingChecked.value = true
  cancelBatchDownload.value = false
  batchDownloadProgressText.value = `添加中 0/${aids.length}`

  try {
    const summary = await runBatchAdd({
      items: aids,
      worker: downloadNormalEpisode,
      shouldCancel: () => cancelBatchDownload.value,
      onProgress: (completed, total) => {
        batchDownloadProgressText.value = `添加中 ${completed}/${total}`
      },
      onItemSuccess: (aid) => {
        checkedIds.value.delete(aid)
        const card = favCardRefsMap.value.get(aid)
        if (card !== undefined) {
          card.playDownloadAnimation()
        }
      },
      concurrency: 2,
      delayMs: 80,
      maxConsecutiveRateLimits: 2,
    })

    if (summary.rateLimited) {
      message.error(
        `触发 B 站风控限制（412），已自动暂停批量添加（成功 ${summary.successCount} 个，失败 ${summary.failCount} 个），请稍等 1–2 分钟或检查代理设置后重试`,
      )
    } else if (summary.canceled) {
      message.warning(`已停止添加：成功 ${summary.successCount} 个，失败 ${summary.failCount} 个`)
    } else if (summary.failCount > 0) {
      message.warning(`批量添加完成：成功 ${summary.successCount} 个，失败 ${summary.failCount} 个`)
    } else {
      message.success(`已添加 ${summary.successCount} 个视频到下载队列`)
    }
  } finally {
    downloadingChecked.value = false
    cancelBatchDownload.value = false
    batchDownloadProgressText.value = ''
  }
}

function useFavCard(
  downloadEpisode: (media: MediaInFav) => Promise<void>,
  checkboxChecked: (media: MediaInFav) => boolean,
  handleCheckboxClick: (media: MediaInFav) => void,
  handleContextMenu: (media: MediaInFav) => void,
) {
  return {
    downloadEpisode,
    checkboxChecked,
    handleCheckboxClick,
    handleContextMenu,
  }
}
</script>

<template>
  <div class="flex flex-col h-full select-none overflow-auto">
    <SelectionArea ref="selectionAreaRef" :options="selectionOptions" @move="updateSelectedIds" @start="unselectAll" />
    <div class="fav-panel-selection-container flex flex-col flex-1 px-2 overflow-auto" @contextmenu="showDropdown">
      <div class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单</div>
      <div class="flex flex-wrap gap-2">
        <template v-for="media in favInfo.medias" :key="media.id">
          <FavCard
            v-if="media.attr === 0 && media.type === 2"
            ref="favCardRefs"
            :data-key="media.id"
            :class="[
              'selectable border border-solid border-transparent',
              selectedIds.has(media.id) ? 'selected shadow-md' : 'hover:bg-gray-1',
            ]"
            :media="media"
            :download-episode="downloadEpisode"
            :checkbox-checked="checkboxChecked"
            :handle-checkbox-click="handleCheckboxClick"
            :handle-context-menu="handleContextMenu"
            :search="searchPaneRef?.search" />

          <FavCard
            v-else-if="media.attr === 0 && media.type === 24"
            ref="favCardRefs"
            class="border border-solid border-transparent hover:border-gray-3"
            :media="media"
            :search="searchPaneRef?.search" />

          <FavCard
            v-else
            ref="favCardRefs"
            class="border border-solid border-transparent hover:border-gray-3"
            :media="media" />
        </template>
      </div>
    </div>

    <div class="flex flex-wrap items-center gap-2 m-2 box-border">
      <n-pagination :page-count="pageCount" :page="currentPage" @update:page="getFav($event)" />
      <n-select class="w-40%" size="small" v-model:value="selectedMediaListId" :options="selectOptions" />
      <div class="ml-auto flex flex-wrap items-center gap-2">
        <n-button size="small" :disabled="currentPageDownloadableIds.length === 0" @click="toggleSelectCurrentPage">
          {{ allCurrentPageChecked ? '取消本页' : '全选本页' }}
        </n-button>
        <n-button
          size="small"
          :disabled="selectingAllFolder || downloadingChecked"
          :loading="selectingAllFolder"
          @click="selectAllInFolder">
          {{ selectAllProgressText }}
        </n-button>
        <n-button v-if="checkedCount > 0" size="small" :disabled="downloadingChecked" @click="clearCheckedIds">
          清空({{ checkedCount }})
        </n-button>
        <n-button v-if="downloadingChecked" size="small" type="warning" @click="stopBatchDownload">停止添加</n-button>
        <n-button
          size="small"
          type="primary"
          :disabled="checkedCount === 0 || downloadingChecked"
          :loading="downloadingChecked"
          @click="downloadCheckedEpisodes">
          {{
            downloadingChecked
              ? batchDownloadProgressText
              : `下载勾选视频${checkedCount > 0 ? `(${checkedCount})` : ''}`
          }}
        </n-button>
      </div>
    </div>

    <n-dropdown
      placement="bottom-start"
      trigger="manual"
      :x="dropdownX"
      :y="dropdownY"
      :options="dropdownOptions"
      :show="dropdownShowing"
      :on-clickoutside="() => (dropdownShowing = false)" />
  </div>
</template>

<style scoped>
.fav-panel-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}
</style>
