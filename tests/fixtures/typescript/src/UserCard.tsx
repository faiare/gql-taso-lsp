import { gql, useMutation, useQuery } from "@apollo/client";
import type { ReactNode } from "react";

import { POST_FIELDS, USER_FIELDS } from "./fragments";

const USER = gql`
  query UserCard($id: ID!, $withPosts: Boolean = false) {
    user(id: $id) {
      ...UserFields
      posts @include(if: $withPosts) {
        ...PostFields
      }
    }
  }
  ${USER_FIELDS}
  ${POST_FIELDS}
`;

const PUBLISH = gql(`
  mutation Publish($id: ID!) {
    publish(input: { id: $id, status: PUBLISHED }) {
      id
      status
    }
  }
`);

/** `/` や引用符の扱いを試すための、よくある書き方。 */
const isEmail = (value: string) => /^[^@'`/]+@[^@]+$/.test(value);
const half = (value: number) => (value + 1) / 2;

const Box = <T extends ReactNode>({ children }: { children: T }) => <div>{children}</div>;

export function UserCard({ id }: { id: string }) {
  const { data, loading } = useQuery<{ user?: { name: string } }>(USER, { variables: { id } });
  const [publish] = useMutation(PUBLISH);

  if (loading) return <p>Loading… don't leave</p>;
  return (
    <Box>
      <h2 className="it's" title={`${data?.user?.name ?? "it's `nobody`"}`}>
        {/* don't */}
        {isEmail(id) ? <b>it's an email</b> : half(id.length) > 3 && <i>`{id}`</i>}
      </h2>
      <button type="button" onClick={() => publish({ variables: { id } })}>
        Publish &amp; close
      </button>
      <></>
    </Box>
  );
}

UserCard.fragments = {
  entry: gql`
    fragment UserCardEntry on User {
      id
      ...UserFields
    }
    ${USER_FIELDS}
  `,
};
