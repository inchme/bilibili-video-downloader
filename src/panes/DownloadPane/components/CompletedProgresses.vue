<script setup lang="tsx">
import { ref, watchEffect, computed, nextTick, DeepReadonly, watch, useTemplateRef } from 'vue'
import { PartialSelectionOptions, SelectionArea, SelectionEvent } from '@viselect/vue'
import { commands } from '../../../bindings.ts'
import { DropdownOption, NButton, NDropdown, NIcon, NInput, useDialog } from 'naive-ui'
import { PhChecks, PhTrash, PhArrowClockwise } from '@phosphor-icons/vue'
import { useStore } from '../../../store.ts'
import DownloadProgress from './DownloadProgress.vue'
import { ProgressData } from '../DownloadPane.vue'

const store = useStore()
const dialog = useDialog()
const searchKeyword = ref<string>('')

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.completed-progresses-selection-container',
}
const selectionAreaRef = useTemplateRef('selectionAreaRef')
const selectedIds = ref<Set<string>>(new Set())
const { dropdownX, dropdownY, dropdownShowing, dropdownOptions, showDropdown } = useDropdown()

const completedProgresses = computed<[string, DeepReadonly<ProgressData>][]>(() =>
  Array.from(store.progresses.entries())
    .filter(([, { state }]) => state === 'Completed')
    .sort((a, b) => (b[1].completed_ts ?? 0) - (a[1].completed_ts ?? 0)),
)

const filteredProgresses = computed<[string, DeepReadonly<ProgressData>][]>(() => {
  const keyword = searchKeyword.value.trim().toLowerCase()
  if (keyword === '') {
    return completedProgresses.value
  }
  return completedProgresses.value.filter(
    ([, p]) =>
      p.episode_title.toLowerCase().includes(keyword) ||
      p.collection_title.toLowerCase().includes(keyword) ||
      (p.part_title ?? '').toLowerCase().includes(keyword) ||
      (p.bvid ?? '').toLowerCase().includes(keyword),
  )
})

function clearCompletedTasks() {
  if (completedProgresses.value.length === 0) {
    return
  }
  dialog.warning({
    title: '清空已完成记录',
    content: `确定要清空全部 ${completedProgresses.value.length} 条已完成记录吗？仅清空下载记录，不会删除已下载的本地文件。`,
    positiveText: '确定清空',
    negativeText: '取消',
    onPositiveClick: () => {
      commands.deleteDownloadTasks(completedProgresses.value.map(([taskId]) => taskId))
    },
  })
}

const PAGE_SIZE = 20
const currentPage = ref<number>(1)
const pageCount = computed<number>(() => {
  return Math.max(1, Math.ceil(filteredProgresses.value.length / PAGE_SIZE))
})
watch(searchKeyword, () => {
  currentPage.value = 1
})
watchEffect(() => {
  if (currentPage.value > pageCount.value) {
    currentPage.value = Math.max(1, pageCount.value)
  }
})

const currentPageProgresses = computed<[string, DeepReadonly<ProgressData>][]>(() => {
  const start = (currentPage.value - 1) * PAGE_SIZE
  const end = start + PAGE_SIZE
  return filteredProgresses.value.slice(start, end)
})

watchEffect(() => {
  // 保证selectedIds中的任务ID都在filteredProgresses中，避免误操作被筛选隐藏的任务
  const filteredIds = new Set(filteredProgresses.value.map(([taskId]) => taskId))
  for (const taskId of selectedIds.value) {
    if (!filteredIds.has(taskId)) {
      selectedIds.value.delete(taskId)
    }
  }
})

watch(currentPage, () => {
  selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })
})

function extractIds(elements: Element[]): string[] {
  return elements
    .map((element) => element.getAttribute('data-key'))
    .filter(Boolean)
    .filter((id) => id !== null)
}

function updateSelectedIds({
  store: {
    changed: { added, removed },
  },
}: SelectionEvent) {
  extractIds(added).forEach((taskId) => selectedIds.value.add(taskId))
  extractIds(removed).forEach((taskId) => selectedIds.value.delete(taskId))
}

function unselectAll({ event, selection }: SelectionEvent) {
  if (!event?.ctrlKey && !event?.metaKey) {
    selection.clearSelection()
    selectedIds.value.clear()
  }
}

function useDropdown() {
  const dropdownX = ref<number>(0)
  const dropdownY = ref<number>(0)
  const dropdownShowing = ref<boolean>(false)
  const dropdownOptions: DropdownOption[] = [
    {
      label: '全选',
      key: 'check all',
      icon: () => (
        <NIcon size="20">
          <PhChecks />
        </NIcon>
      ),
      props: {
        onClick: () => {
          filteredProgresses.value.forEach(([taskId]) => selectedIds.value.add(taskId))
          dropdownShowing.value = false
        },
      },
    },
    {
      label: '重来',
      key: 'restart',
      icon: () => (
        <NIcon size="20">
          <PhArrowClockwise />
        </NIcon>
      ),
      props: {
        onClick: () => {
          if (selectedIds.value.size > 0) {
            commands.restartDownloadTasks(Array.from(selectedIds.value))
          }
          dropdownShowing.value = false
        },
      },
    },
    {
      label: '删除',
      key: 'delete',
      icon: () => (
        <NIcon size="20">
          <PhTrash />
        </NIcon>
      ),
      props: {
        onClick: () => {
          if (selectedIds.value.size > 0) {
            commands.deleteDownloadTasks(Array.from(selectedIds.value).reverse())
          }
          dropdownShowing.value = false
        },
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

defineExpose({
  pageCount,
  currentPage,
})
</script>

<template>
  <div class="h-full flex flex-col overflow-hidden">
    <div class="flex items-center flex-wrap gap-2 px-2 mb-1 flex-shrink-0">
      <span class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单</span>
      <div class="ml-auto flex items-center flex-wrap gap-2">
        <n-input size="tiny" class="w-44" v-model:value="searchKeyword" clearable placeholder="筛选标题/BV..." />
        <n-button size="tiny" :disabled="completedProgresses.length === 0" @click="clearCompletedTasks">
          清空记录 ({{ completedProgresses.length }})
        </n-button>
      </div>
    </div>

    <SelectionArea ref="selectionAreaRef" :options="selectionOptions" @move="updateSelectedIds" @start="unselectAll" />
    <div class="completed-progresses-selection-container flex-1 flex flex-col px-2" @contextmenu="showDropdown">
      <DownloadProgress
        v-for="[taskId, p] in currentPageProgresses"
        :key="taskId"
        :data-key="taskId"
        :p="p"
        v-model:selected-ids="selectedIds" />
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
.completed-progresses-selection-container {
  @apply select-none overflow-auto;
}

.completed-progresses-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}
</style>
