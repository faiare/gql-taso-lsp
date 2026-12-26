<template>
  <ul>
    <li v-for="post in posts" :key="post.id">it's {{ post.title }} `quoted`</li>
  </ul>
</template>

<script setup lang="ts">
import { useQuery } from "@vue/apollo-composable";
import gql from "graphql-tag";
import { computed } from "vue";

import { POST_FIELDS } from "./fragments";

const { result } = useQuery(gql`
  query PostList {
    posts(first: 5) {
      nodes {
        ...PostFields
      }
    }
  }
  ${POST_FIELDS}
`);
const posts = computed(() => result.value?.posts.nodes ?? []);
</script>

<style scoped>
li::before {
  content: "gql`";
}
</style>
