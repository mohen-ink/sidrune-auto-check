<script setup lang="ts">
defineProps<{
  modelValue: boolean;
  disabled?: boolean;
}>();

const emit = defineEmits<{
  (e: "update:modelValue", value: boolean): void;
}>();
</script>

<template>
  <button
    type="button"
    role="switch"
    :aria-checked="modelValue"
    :disabled="disabled"
    @click="emit('update:modelValue', !modelValue)"
    :class="[
      'relative inline-flex h-5.5 w-10 shrink-0 cursor-pointer items-center rounded-full transition-colors duration-200 focus:outline-none focus:ring-2 focus:ring-neutral-900/15',
      modelValue ? 'bg-neutral-900' : 'bg-neutral-200',
      disabled ? 'opacity-50 cursor-not-allowed' : ''
    ]"
  >
    <span
      :class="[
        'pointer-events-none inline-block h-4.5 w-4.5 transform rounded-full bg-white shadow-xs transition duration-200',
        modelValue ? 'translate-x-5' : 'translate-x-0.5'
      ]"
    />
  </button>
</template>
