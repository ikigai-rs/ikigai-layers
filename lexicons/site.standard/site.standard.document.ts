import { lx } from 'prototypey'
import { MB } from '../constants.ts'

export const siteStandardDocument = lx.lexicon('site.standard.document', {
    main: lx.record({
        key: 'tid',
        type: 'record',
        record: lx.object({
            site: lx.string({
                required: true,
                format: 'uri',
                description: 'Points to a publication record (at://) or a publication url (https://) for loose documents. Avoid trailing slashes.'
            }),
            path: lx.string({
                description: 'Combine with site or publication url to construct a canonical URL to the document. Prepend with a leading slash.'
            }),
            title: lx.string({
                required: true,
                maxLength: 5000,
                maxGraphemes: 500,
                description: 'Title of the document.'
            }),
            description: lx.string({
                maxLength: 30000,
                maxGraphemes: 3000,
                description: 'A brief description or excerpt from the document.'
            }),
            coverImage: lx.blob({
                maxSize: 1 * MB,
                accept: ['image/*'],
                description: 'Image to used for thumbnail or cover image. Less than 1MB is size.'
            }),
            content: lx.union([], {
                closed: false,
                description: 'Open union used to define the record\'s content. Each entry must specify a $type and may be extended with other lexicons to support additional content formats.'
            }),
            textContent: lx.string({
                description: 'Plaintext representation of the documents contents. Should not contain markdown or other formatting.'
            }),
            bskyPostRef: lx.ref('com.atproto.repo.strongRef', {
                description: 'Strong reference to a Bluesky post. Useful to keep track of comments off-platform.'
            }),
            tags: lx.array({
                type: 'string',
                maxLength: 1280,
                maxGraphemes: 128,
            }, {
                description: 'Array of strings used to tag or categorize the document. Avoid prepending tags with hashtags.'
            }),
            labels: lx.union(["com.atproto.label.defs#selfLabels"], {
                description: "Self-label values for this post. Effectively content warnings.",
            }),
            links: lx.union([], {
                description: "Array of values describing relationships between this document and external resources"
            }),
            contributors: lx.array({
                type:"ref", ref:"#contributor"
            }),
            publishedAt: lx.string({
                required: true,
                format: 'datetime',
                description: 'Timestamp of the documents publish time.'
            }),
            updatedAt: lx.string({
                format: 'datetime',
                description: 'Timestamp of the documents last edit.'
            })
        }),
        description: 'A document record representing a published article, blog post, or other content. Documents can belong to a publication or exist independently.'
    }),
    contributor: lx.object({
        did: lx.string({format:"did", required: true}),
        role: lx.string({
            maxLength: 1000,
            maxGraphemes: 100,
        }),
        displayName: lx.string({
            maxLength: 1000,
            maxGraphemes: 100,
        })
    })
})