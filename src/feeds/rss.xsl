<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
  xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
  xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
  xmlns:ik="https://ikigai-rs.dev/ns#"
  xmlns:rss="http://purl.org/rss/1.0/"
  xmlns:content="http://purl.org/rss/1.0/modules/content/"
  xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:dcterms="http://purl.org/dc/terms/"
  exclude-result-prefixes="rdf rdfs ik rss dcterms">
  <!-- The feed graph as grouped RDF/XML. Only opted-in names reach dc:creator.
       The layer IRI identifies the channel until it has a public page URL. -->
  <xsl:output method="xml" media-type="application/rss+xml"/>
  <xsl:template match="/">
    <xsl:variable name="feed" select="/rdf:RDF/ik:Feed"/>
    <xsl:variable name="publisher" select="$feed/rdfs:label"/>
    <rss version="2.0">
      <channel>
        <title><xsl:value-of select="$publisher"/></title>
        <link><xsl:value-of select="$feed/@rdf:about"/></link>
        <description><xsl:value-of select="$publisher"/></description>
        <xsl:apply-templates select="/rdf:RDF/rss:item">
          <xsl:sort select="ik:seq" data-type="number" order="descending"/>
        </xsl:apply-templates>
      </channel>
    </rss>
  </xsl:template>
  <xsl:template match="rss:item">
    <xsl:variable name="publisher" select="/rdf:RDF/ik:Feed/rdfs:label"/>
    <item>
      <guid isPermaLink="false"><xsl:value-of select="@rdf:about"/></guid>
      <title>
        <xsl:choose>
          <xsl:when test="rss:title"><xsl:value-of select="rss:title[1]"/></xsl:when>
          <xsl:otherwise>(untitled)</xsl:otherwise>
        </xsl:choose>
      </title>
      <xsl:if test="content:encoded">
        <content:encoded><xsl:value-of select="content:encoded[1]"/></content:encoded>
      </xsl:if>
      <dc:creator>
        <xsl:choose>
          <xsl:when test="dc:creator"><xsl:value-of select="dc:creator"/></xsl:when>
          <xsl:otherwise><xsl:value-of select="$publisher"/></xsl:otherwise>
        </xsl:choose>
      </dc:creator>
      <!-- Host stamps are UTC. RSS dates have whole seconds. -->
      <xsl:variable name="at" select="dcterms:issued"/>
      <pubDate>
        <xsl:value-of select="substring($at,9,2)"/>
        <xsl:text> </xsl:text>
        <xsl:value-of select="substring('JanFebMarAprMayJunJulAugSepOctNovDec', number(substring($at,6,2)) * 3 - 2, 3)"/>
        <xsl:text> </xsl:text>
        <xsl:value-of select="substring($at,1,4)"/>
        <xsl:text> </xsl:text>
        <xsl:value-of select="substring($at,12,8)"/>
        <xsl:text> +0000</xsl:text>
      </pubDate>
      <xsl:for-each select="dcterms:subject">
        <category><xsl:value-of select="@rdf:resource"/></category>
      </xsl:for-each>
    </item>
  </xsl:template>
</xsl:stylesheet>
