<script setup lang="ts">
import { useStore } from '../../../store.ts'
import { NInput, NInputGroup, NInputGroupLabel, NInputNumber, NRadioButton, NRadioGroup, NTooltip } from 'naive-ui'
import { ref } from 'vue'

const store = useStore()

const proxyHost = ref<string>(store.config?.proxy_host ?? '')

function handleTaskConcurrencyUpdate(value: number | null) {
  if (store.config === undefined || value === null || !Number.isFinite(value)) {
    return
  }
  store.config.task_concurrency = Math.min(8, Math.max(1, Math.round(value)))
}

function handleChunkConcurrencyUpdate(value: number | null) {
  if (store.config === undefined || value === null || !Number.isFinite(value)) {
    return
  }
  store.config.chunk_concurrency = Math.min(32, Math.max(1, Math.round(value)))
}

function handleProxyPortUpdate(value: number | null) {
  if (store.config === undefined || value === null || !Number.isFinite(value)) {
    return
  }
  store.config.proxy_port = Math.min(65535, Math.max(1, Math.round(value)))
}

function handleTaskIntervalUpdate(value: number | null) {
  if (store.config === undefined || value === null || !Number.isFinite(value)) {
    return
  }
  store.config.task_download_interval_sec = Math.max(0, Math.round(value))
}

function handleChunkIntervalUpdate(value: number | null) {
  if (store.config === undefined || value === null || !Number.isFinite(value)) {
    return
  }
  store.config.chunk_download_interval_sec = Math.max(0, Math.round(value))
}
</script>

<template>
  <div v-if="store.config !== undefined" class="flex flex-col gap-row-2">
    <div class="flex flex-col">
      <span class="font-bold">代理类型</span>
      <n-radio-group v-model:value="store.config.proxy_mode" size="small">
        <n-radio-button value="NoProxy">直连</n-radio-button>
        <n-radio-button value="System">系统代理</n-radio-button>
        <n-radio-button value="Custom">自定义</n-radio-button>
      </n-radio-group>

      <n-input-group v-if="store.config.proxy_mode === 'Custom'" class="mt-1">
        <n-input-group-label size="small">http://</n-input-group-label>
        <n-input
          v-model:value="proxyHost"
          size="small"
          placeholder=""
          @blur="store.config.proxy_host = proxyHost"
          @keydown.enter="store.config.proxy_host = proxyHost" />
        <n-input-group-label size="small">:</n-input-group-label>
        <n-input-number
          :value="store.config.proxy_port"
          size="small"
          placeholder=""
          :min="1"
          :max="65535"
          :precision="0"
          @update:value="handleProxyPortUpdate" />
      </n-input-group>
    </div>

    <div class="flex flex-col gap-row-1">
      <span class="font-bold">下载速度</span>
      <div class="flex gap-1">
        <n-tooltip placement="top" trigger="hover">
          <div>最多有多少个任务同时下载，修改后立即生效；建议 3~5，过高可能触发B站风控</div>
          <template #trigger>
            <n-input-group class="w-40%">
              <n-input-group-label size="small">任务并发</n-input-group-label>
              <n-input-number
                class="w-full"
                :value="store.config.task_concurrency"
                size="small"
                :min="1"
                :max="8"
                :precision="0"
                @update:value="handleTaskConcurrencyUpdate" />
            </n-input-group>
          </template>
        </n-tooltip>
        <n-tooltip placement="top" trigger="hover">
          <div>每个任务下载完成后休息多久</div>
          <template #trigger>
            <n-input-group class="w-60%">
              <n-input-group-label size="small">任务下载间隔</n-input-group-label>
              <n-input-number
                class="w-full"
                :value="store.config.task_download_interval_sec"
                size="small"
                :min="0"
                :precision="0"
                @update:value="handleTaskIntervalUpdate" />
              <n-input-group-label size="small">秒</n-input-group-label>
            </n-input-group>
          </template>
        </n-tooltip>
      </div>

      <div class="flex gap-1">
        <n-tooltip placement="top" trigger="hover">
          <div>最多有多少个分片同时下载，修改后立即生效；建议 8~24，过高可能触发CDN限流</div>
          <template #trigger>
            <n-input-group class="w-40%">
              <n-input-group-label size="small">分片并发</n-input-group-label>
              <n-input-number
                class="w-full"
                :value="store.config.chunk_concurrency"
                size="small"
                :min="1"
                :max="32"
                :precision="0"
                @update:value="handleChunkConcurrencyUpdate" />
            </n-input-group>
          </template>
        </n-tooltip>
        <n-tooltip placement="top" trigger="hover">
          <div>每个分片下载完成后休息多久</div>
          <template #trigger>
            <n-input-group class="w-60%">
              <n-input-group-label size="small">分片下载间隔</n-input-group-label>
              <n-input-number
                class="w-full"
                :value="store.config.chunk_download_interval_sec"
                size="small"
                :min="0"
                :precision="0"
                @update:value="handleChunkIntervalUpdate" />
              <n-input-group-label size="small">秒</n-input-group-label>
            </n-input-group>
          </template>
        </n-tooltip>
      </div>
    </div>
  </div>
</template>
