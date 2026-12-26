export const typeDefs = `#graphql
  "投稿への \`Comment\`"
  type Comment {
    id: ID!
    post: Post!
  }

  extend type Query {
    comments(post: ID!): [Comment!]!
  }
`;
