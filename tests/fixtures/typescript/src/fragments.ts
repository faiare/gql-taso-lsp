import { gql } from "graphql-tag";

export const USER_FIELDS = gql`
  fragment UserFields on User {
    id
    name
  }
`;

// 1 つのテンプレートで、ほかのフラグメントを足す。
export const POST_FIELDS = gql`
  ${USER_FIELDS}

  fragment PostFields on Post {
    id
    title
    status
    author {
      ...UserFields
    }
  }
`;
