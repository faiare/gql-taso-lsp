import { GraphQLClient } from "graphql-request";

import { graphql } from "./gql";

const client = new GraphQLClient("https://example.com/graphql");

const Posts = graphql(/* GraphQL */ `
  query Posts($first: Int!, $after: String) {
    posts(first: $first, after: $after) {
      nodes {
        id
        author {
          name
        }
      }
      endCursor
    }
  }
`);

export const posts = <T>(after?: T) => client.request(Posts, { first: 20, after });

export const title = (id: string) =>
  client.request<{ user: { posts: { title: string }[] } }>(
    /* GraphQL */ `
      query Titles($id: ID!) {
        user(id: $id) {
          posts {
            title
          }
        }
      }
    `,
    { id },
  );

export const ping = graphql("query Ping { __typename }");
