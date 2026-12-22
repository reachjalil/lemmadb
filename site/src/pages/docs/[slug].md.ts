import { type Doc, docs, markdown } from '../../lib/docs';

export const getStaticPaths = () => docs.map((doc) => ({ params: { slug: doc.id }, props: { doc } }));
export const GET = ({ props }: { props: { doc: Doc } }) => new Response(markdown(props.doc));
