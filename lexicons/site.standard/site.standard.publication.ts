import { lx } from 'prototypey'
import { siteStandardThemeBasic } from './site.standard.theme.basic.ts'
import { MB } from '../constants.ts'

export const siteStandardPublication = lx.lexicon('site.standard.publication', {
    main: lx.record({
        key: 'tid',
        type: 'record',
        record: lx.object({
            url: lx.string({
                required: true,
                format: 'uri',
                description: 'Base publication url (ex: https://standard.site). The canonical document URL is formed by combining this value with the document path.'
            }),
            icon: lx.blob({
                maxSize: 1 * MB,
                accept: ['image/*'],
                description: 'Square image to identify the publication. Should be at least 256x256.'
            }),
            name: lx.string({
                required: true,
                maxLength: 5000,
                maxGraphemes: 500,
                description: 'Name of the publication.'
            }),
            description: lx.string({
                maxLength: 30000,
                maxGraphemes: 3000,
                description: 'Brief description of the publication.'
            }),
            basicTheme: lx.ref(siteStandardThemeBasic.json.id, {
                description: 'Simplified publication theme for tools and apps to utilize when displaying content.'
            }),
            preferences: lx.ref('#preferences', {
                description: 'Object containing platform specific preferences (with a few shared properties).'
            }),
            labels: lx.union(["com.atproto.label.defs#selfLabels"], {
                description: "Self-label values for this publication. Effectively content warnings.",
            })
        }),
        description: 'A publication record representing a blog, website, or content platform. Publications serve as containers for documents and define the overall branding and settings.'
    }),
    preferences: lx.object({
        showInDiscover: lx.boolean({
            default: true,
            description: 'Boolean which decides whether the publication should appear in discovery feeds.'
        }),
    }),

})